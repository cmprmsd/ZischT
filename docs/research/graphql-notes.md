# plan2 GraphQL / gating / helper-endpoint notes

Source tree: `/home/user/Tmp/warp-local/upstream` (paths below are relative to it unless absolute). Line numbers are for the patched tree (HEAD = patch 0006, `8b1fe03`).
Build under discussion: features `release_bundle,gui,nld_classifier_v2,skip_login` (packaging/warp-local/PKGBUILD:68) plus `default` features of app/Cargo.toml:511-726.

Conventions: **RECONSTRUCTED** = derived from the cynic structs + schema, not captured from the wire. **UNKNOWN** = could not be established from source on disk.

## !! Read first: the upstream working tree changed while these notes were being written

Sections 0, A, B.1-B.4 and C were researched against **HEAD `8b1fe03` (patch 0006), clean tree**. During the research somebody else left **uncommitted edits in `upstream/`** (`git status --short`: 16 files; I did not make them). Sections B5 and D were researched later and partly see that working tree (WT). Line numbers in A/B.1-B.4 for the edited files (`app/src/auth/auth_manager.rs` after line 308, `app/src/lib.rs` after ~771, `crates/warp_features/src/lib.rs` after ~1190, `crates/warp_server_client/src/auth/session.rs`) are shifted in WT. WT deltas that change conclusions in my sections:

1. `AuthManager::refresh_user` now calls a new `start_local_session` for `Credentials::Test` (WT app/src/auth/auth_manager.rs:308-348) when a server is configured: `SettingsInitializer::handle_user_fetched`, `TeamTesterStatus::initiate_data_pollers(false)`, `CloudPreferencesSyncer::handle_user_fetched`, `AIRequestUsageModel::refresh_request_usage_async`. So in WT: **`GetRequestLimitInfo` is also sent by `AIRequestUsageModel` at every start** (B.2 said "never here" for that trigger), and the workspace/Drive pollers run (`GetWorkspacesMetadataForUser`, `GetUpdatedCloudObjects`; see B5.2), making the workspace `featureModelChoice` a live route for the model list (A.0 route 2). It still does **not** call `update_feature_model_choices`, so `GetFeatureModelChoices` remains unsent in WT too.
2. `LOCAL_BUILD_DISABLED_FLAGS` gained `SuperGrok`, `ChatGPTSubscription`, `SoloUserByok`, `GeminiEnterprise`, `FactoryMcp`, `PreviewUrlsMcp`, `SshRemoteServer` (WT crates/warp_features/src/lib.rs, `git diff`). Consequences: `GetChatGPTConnection` should no longer be sent (both call sites are behind `FeatureFlag::ChatGPTSubscription`, app/src/lib.rs ~1983 and settings_view/warp_agent_page.rs:1181) and the ChatGPT-change trigger for `GetFeatureModelChoices` is dead; `is_byo_api_key_enabled` is now **false** with no workspace (it falls back to `FeatureFlag::SoloUserByok`), while `is_byo_endpoint_enabled` still defaults to `true` (A.5, B.3).
3. Server experiments are ignored in a login-free build (WT app/src/server/experiments/mod.rs:68-72), so the server cannot flip flags.
4. `Credentials::Test` now maps to the shared bearer token in `Credentials::auth_token` too (WT crates/warp_server_auth/src/credentials.rs), closing the second path the audit doc mentions.

Re-check any line reference in those four files before quoting it in the plan.

Answer to an UNKNOWN raised in section D: the local placeholder user **does** pass the anonymous check in `is_any_ai_enabled` (B.1 point 3).

---

## 0. How the query texts were validated (read this first)

The cynic crate source is **not on disk** (no cargo registry / vendor dir anywhere outside `target/`; Cargo.lock pins `cynic 3.13.0`, Cargo.lock:3995). I reconstructed the query text from memory of cynic 3's printer (2-space indent, `__typename` first inside every `InlineFragments` selection, fields in struct order, snake_case -> camelCase, operation name = root struct name, variables in struct order) and then **checked the reconstruction against the recorded request sizes** in `/home/user/Tmp/warp-local/build/pkg-stub/requests.jsonl` (logstub records `body_bytes`):

| op | observed body_bytes | len(json(query)) + len(opName) | residual |
|---|---|---|---|
| GetReferralInfo | 523 | 303 | 220 |
| GetAvailableHarnesses | 697 | 477 | 220 |
| UserGithubInfo | 629 | 409 | 220 |
| GetChatGPTConnection | 1785 | 1565 | 220 |
| GetRequestLimitInfo | 3324 | 3104 | 220 |
| GetConversationUsage | 2715 | 2443 (+ 52 for `,"days":30,"limit":20,"lastUpdatedEndTimestamp":null`) | 220 |

The residual (JSON wrapper + `requestContext` variables, identical for every op) is the same 220 bytes for all six, so the reconstructed texts are byte-length-exact relative to each other, including the long `UserFacingError` fragment and the argument/variable syntax. What this does **not** prove: the exact trailing whitespace (I assumed cynic's `}\n\n` ending) and the order of same-length siblings. Neither matters to a server that parses GraphQL or dispatches on `?op=` / `operationName`.
Predicted sizes for ops not yet seen, same machine: `GetFeatureModelChoices` = **5389** bytes, `GetAICreditAvailability` = **1793** bytes. If the stub ever logs these with a different size the reconstruction below is wrong for that op.

Script used: `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/q/gen.py`; raw texts in `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/q/out/<Op>.graphql`.

**Practical advice for the server:** dispatch on the `op` URL query parameter (crates/graphql/src/client.rs:124-129) or the body's `operationName`; do not try to execute the query text. Return canned JSON per op.

Variables for every op that only takes `requestContext` (crates/graphql/src/api/request_context.rs:3-23, filled by `get_request_context`, crates/graphql/src/client.rs:219-242):

```json
{"requestContext":{"clientContext":{"version":null},"osContext":{"category":"Linux","linuxKernelVersion":"<kernel>","name":"<distro name>","version":"<distro version or null>"}}}
```
`clientContext.version` is `ChannelState::app_version()`, which is `None` in this build (warp.log line 12: `... and version None`). `None` serialises as explicit `null` (confirmed by the size check on GetConversationUsage's `lastUpdatedEndTimestamp`).

Scalars / enums on the wire:
- `Time` = `ServerTimestamp(chrono::DateTime<Utc>)` with derived serde (crates/graphql/src/scalars/time.rs:5-6) -> RFC 3339 string, e.g. `"2026-12-06T00:00:00Z"` (used verbatim in crates/graphql/src/api/queries/get_request_limit_info_tests.rs:20).
- `Uint` = `Uint32(pub u32)` `#[serde(transparent)]` (crates/graphql/src/scalars/uint32.rs:8-10) -> a plain non-negative JSON number (`200000`), not a string. Negative or > 4294967295 fails the whole response.
- `ID` (`cynic::Id`) -> JSON string.
- Enums: cynic's default rename is SCREAMING_SNAKE_CASE and the schema agrees: `LlmProvider` = `ANTHROPIC|GOOGLE|OPENAI|UNKNOWN|XAI` (schema.graphql:2410-2416); `LlmModelHost` = `AWS_BEDROCK|CUSTOM_ENDPOINT|DIRECT_API|GEMINI_ENTERPRISE` (2355-2360); `DisableReason` = `ADMIN_DISABLED|OUT_OF_REQUESTS|PROVIDER_OUTAGE|REQUIRES_UPGRADE` (1341-1346); `RequestLimitRefreshDuration` = `EVERY_TWO_WEEKS|MONTHLY|WEEKLY` (3240-3244); `BonusGrantType` = `AMBIENT_ONLY|ANY` (645-648); `BonusGrantScope` = `USER|TEAM|WORKSPACE` (632-636); `AgentHarness` = `CLAUDE_CODE|CODEX|GEMINI|OZ|PI` (299-305); `ContextWindowSegmentType` = `UNKNOWN|SYSTEM_PROMPT|TOOL_DEFINITIONS|CONVERSATION_HISTORY|LATEST_INPUT|IMAGES|OTHER` (905-913); `AICreditAvailabilityDenialReason` incl. `NONE`, `OUT_OF_CREDITS` (100-108); `AICreditAvailabilitySource` = `AMBIENT_BONUS_GRANT|BASE_LIMIT|BONUS_GRANT|OVERAGE|PAYG` (110-116).
- Enums **without** a `#[cynic(fallback)]` variant reject unknown strings and fail the whole response: `RequestLimitRefreshDuration` (crates/graphql/src/api/ai.rs:13-18), `BonusGrantType` (billing.rs:36-40), `ContextWindowSegmentType` (get_conversation_usage.rs:131-140). The others listed above have a fallback.

---

## A. Model picker (item 7)

### A.0 Headline finding (surprising)

**The standalone `GetFeatureModelChoices` query is effectively dead code in the login-free build.** The model picker never fetches; it only reads an in-memory catalogue. That catalogue is filled from three places, none of which runs today:

1. the `GetUser` response (`AuthManager::on_user_fetched` -> `prefs.update_feature_model_choices(Ok(llms), ctx)`, app/src/auth/auth_manager.rs:471-473; `llms` comes from `user_properties.llms.try_into().unwrap_or_default()`, app/src/auth/user_properties.rs:48-49). Never runs: `refresh_user` returns early for the placeholder credentials (auth_manager.rs:308-311).
2. the workspace-metadata refresh (`TeamUpdateManager::refresh_workspace_metadata`, whose response carries `featureModelChoice` per workspace/team, type `warp_graphql::workspace::FeatureModelChoice`, converted at app/src/server/server_api/ai.rs:4184-4195). Pollers never start (docs/audit/server-endpoints.md). See section B5 for whether any path still reaches it.
3. `LLMPreferences::refresh_available_models` -> `GetFeatureModelChoices`. Its only callers:
   - `refresh_onboarding_account_state` (app/src/root_view.rs:175-189) and `RootView::create_agent_onboarding_view` (root_view.rs:2184-2192). Onboarding is only created when the user is **not** logged in at startup (root_view.rs:1931-1947) or `!is_onboarded` on auth completion (root_view.rs:4141-4154). The placeholder user has credentials (`is_logged_in()` = `credentials.is_some()`, crates/warp_server_auth/src/auth_state.rs:360-362; set at auth_state.rs:122-131) and `is_onboarded: true` (crates/warp_server_auth/src/user.rs:181), so onboarding never appears.
   - `refresh_models_if_chatgpt_subscription_changed` (app/src/ai/llms.rs:2063-2085), only when the ChatGPT connection status **changes** after having been seen once (`if previous.is_none_or(|previous| previous == connected) { return; }`, llms.rs:2077-2079). A constant "not connected" answer never triggers it.
   - `#[cfg(feature = "agent_mode_evals")] me.refresh_available_models(&ResolvedTeamScope::teamless(), ctx);` in `LLMPreferences::new` (llms.rs:898-903) - not compiled in.

   The comment there states the design: "In production, this is handled reactively (on auth complete, network online, etc.) to avoid duplicate requests at startup." (llms.rs:900-901).

That is why the wire audit never saw it, and why "open the model picker" will not produce it either (the audit doc's "Need interaction (opening the model picker...)" line is wrong for this op). **Consequence for the plan:** to get a server-defined model list into the client you need one of: (a) a one-line client patch extending the `agent_mode_evals` cfg at llms.rs:902 to `skip_login` (smallest change; then `GetFeatureModelChoices` fires once per start, at `LLMPreferences` construction); (b) make the placeholder credentials perform `GetUser` and answer it (larger response, also unlocks Drive start-up work); (c) answer the workspace-metadata query if some path reaches it (B5). Without any of these the client sends the hard-coded model id `auto` (A.3.5) and the server must map it.

### A.1 Query text (RECONSTRUCTED, not yet seen on the wire)

Structs: crates/graphql/src/api/queries/get_feature_model_choices.rs:5-139. `op=GetFeatureModelChoices`.

```graphql
query GetFeatureModelChoices($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        workspaces {
          featureModelChoice {
            agentMode {
              defaultId
              choices {
                displayName
                baseModelName
                id
                reasoningLevel
                usageMetadata {
                  creditMultiplier
                  requestMultiplier
                }
                description
                disableReason
                visionSupported
                spec {
                  cost
                  quality
                  speed
                }
                provider
                hostConfigs {
                  enabled
                  modelRoutingHost
                }
                pricing {
                  discountPercentage
                }
                contextWindow {
                  isConfigurable
                  min
                  max
                  default
                }
              }
              preferredCodexModelId
            }
            planning {
              defaultId
              choices {
                displayName
                baseModelName
                id
                reasoningLevel
                usageMetadata {
                  creditMultiplier
                  requestMultiplier
                }
                description
                disableReason
                visionSupported
                spec {
                  cost
                  quality
                  speed
                }
                provider
                hostConfigs {
                  enabled
                  modelRoutingHost
                }
                pricing {
                  discountPercentage
                }
                contextWindow {
                  isConfigurable
                  min
                  max
                  default
                }
              }
              preferredCodexModelId
            }
            coding {
              defaultId
              choices {
                displayName
                baseModelName
                id
                reasoningLevel
                usageMetadata {
                  creditMultiplier
                  requestMultiplier
                }
                description
                disableReason
                visionSupported
                spec {
                  cost
                  quality
                  speed
                }
                provider
                hostConfigs {
                  enabled
                  modelRoutingHost
                }
                pricing {
                  discountPercentage
                }
                contextWindow {
                  isConfigurable
                  min
                  max
                  default
                }
              }
              preferredCodexModelId
            }
            cliAgent {
              defaultId
              choices {
                displayName
                baseModelName
                id
                reasoningLevel
                usageMetadata {
                  creditMultiplier
                  requestMultiplier
                }
                description
                disableReason
                visionSupported
                spec {
                  cost
                  quality
                  speed
                }
                provider
                hostConfigs {
                  enabled
                  modelRoutingHost
                }
                pricing {
                  discountPercentage
                }
                contextWindow {
                  isConfigurable
                  min
                  max
                  default
                }
              }
              preferredCodexModelId
            }
            computerUseAgent {
              defaultId
              choices {
                displayName
                baseModelName
                id
                reasoningLevel
                usageMetadata {
                  creditMultiplier
                  requestMultiplier
                }
                description
                disableReason
                visionSupported
                spec {
                  cost
                  quality
                  speed
                }
                provider
                hostConfigs {
                  enabled
                  modelRoutingHost
                }
                pricing {
                  discountPercentage
                }
                contextWindow {
                  isConfigurable
                  min
                  max
                  default
                }
              }
              preferredCodexModelId
            }
          }
        }
      }
    }
  }
}
```

Notes: `user` is selected through `#[derive(cynic::InlineFragments)] enum UserResult { UserOutput(UserOutput), #[cynic(fallback)] Unknown }` (get_feature_model_choices.rs:23-28), so the response object for `user` must carry `"__typename": "UserOutput"`; any other typename (or `UserFacingError`) lands in `Unknown` and the call fails with "Failed to get available feature model choices" (ai.rs:2866). All five `AvailableLlms` selections are identical. `onboardingInfo` exists in the schema (schema.graphql:2342) but is not selected.

### A.2 Minimal valid response (every selected field present; one model)

```json
{"data":{"user":{"__typename":"UserOutput","user":{"workspaces":[{"featureModelChoice":{
  "agentMode":       {"defaultId":"local-default","choices":[MODEL],"preferredCodexModelId":null},
  "planning":        {"defaultId":"local-default","choices":[MODEL],"preferredCodexModelId":null},
  "coding":          {"defaultId":"local-default","choices":[MODEL],"preferredCodexModelId":null},
  "cliAgent":        {"defaultId":"local-default","choices":[MODEL],"preferredCodexModelId":null},
  "computerUseAgent":{"defaultId":"local-default","choices":[MODEL],"preferredCodexModelId":null}
}}]}}}}
```
with `MODEL` =
```json
{"displayName":"Local model","baseModelName":"Local model","id":"local-default",
 "reasoningLevel":null,
 "usageMetadata":{"creditMultiplier":null,"requestMultiplier":1},
 "description":null,"disableReason":null,"visionSupported":true,"spec":null,
 "provider":"UNKNOWN",
 "hostConfigs":[{"enabled":true,"modelRoutingHost":"DIRECT_API"}],
 "pricing":{"discountPercentage":null},
 "contextWindow":{"isConfigurable":false,"min":200000,"max":200000,"default":200000}}
```
Field notes:
- Non-null in the Rust struct (must be present and non-null): `displayName`, `baseModelName`, `id`, `usageMetadata.requestMultiplier` (Int), `visionSupported`, `provider`, `hostConfigs` (list, may be `[]`), `pricing` (object), `contextWindow.{isConfigurable,min,max,default}`; `defaultId`, `choices`.
- Nullable (`Option`): `reasoningLevel`, `usageMetadata.creditMultiplier`, `description`, `disableReason`, `spec` (if non-null needs `cost`,`quality`,`speed` floats), `pricing.discountPercentage`, `preferredCodexModelId`. Send them as explicit `null` (see C.4 on missing keys).
- `spec` values feed the cost/quality/speed bars in the picker sidecar (data_source.rs:700-707); `null` is fine.
- `planning` must be present and well-formed but is thrown away: `ModelsByFeature` has no planning field (llms.rs:680-694; conversion ai.rs:4167-4182 reads `agent_mode`, `coding`, `cli_agent`, `computer_use_agent` only). Its `choices` may even be `[]`.

### A.3 How the app converts and uses it

1. **Conversion** (app/src/server/server_api/ai.rs:2849-2868): takes `workspaces.remove(0)` - only the **first** workspace is used; `workspaces: []` -> `Err("Failed to get available feature model choices")`. Then `FeatureModelChoice -> ModelsByFeature` (ai.rs:4167-4182), each `AvailableLlms -> AvailableLLMs::new(default_id, choices, preferred_codex_model_id)` (ai.rs:4197-4209, llms.rs:584-613):
   - `choices` empty for any of agentMode/coding/cliAgent/computerUseAgent -> `Err("Tried to create AvailableLLMs with empty`choices`.")` -> the **whole** fetch fails (the `?` in ai.rs:4175-4180).
   - `defaultId` not among `choices` -> not fatal: `report_error!("Default LLM ID not present in choices, falling back to first choice", ...)` and the first choice becomes the default (llms.rs:594-606).
   - `LlmInfo -> LLMInfo` (ai.rs:4223-4260): `request_multiplier.max(1)`; `hostConfigs` list -> map keyed by host (duplicates: last wins + `log::warn!`); unknown `provider` string -> `LLMProvider::Unknown` + once-per-run `report_error!` (crates/ai/src/llm_provider.rs:103-110); unknown `disableReason` string -> `DisableReason::Unavailable` (ai.rs:4399-4401), which **hides nothing but makes the row unselectable and clears stored preferences** (llms.rs:324-330); unknown `modelRoutingHost` -> `LLMModelHost::Unknown` + warn (ai.rs:4336-4341).
2. **On success** (llms.rs:2003-2013): if the result differs from the current catalogue, `on_server_update(team_uid, update, ctx)` (llms.rs:2097-2146) stores it via `UserWorkspaces::set_feature_model_choice_for_team_uid` and emits `LLMPreferencesEvent::UpdatedAvailableLLMs`; it also reconciles stored selections (`reconcile_disabled_model_preferences`, llms.rs:2163-2264) and may arm a "new models available" popup: `has_existing_persisted_config = old != ModelsByFeature::default()`; popup is `WaitingToBeShown` only when the previous catalogue was non-default and there are new agent-mode choices (llms.rs:2109, 2125-2143; names starting with `lite` are filtered, llms.rs:1943). First fetch after start -> no popup.
3. **On failure** (llms.rs:2014-2019): `report_error!(e.context("Failed to fetch LLMs from server"))` and `agent_mode_models_unavailable[team] = true`. That flag is only read by the agent SDK validators (app/src/ai/agent_sdk/common.rs:55,193) and integration tests - no interactive UI effect. No retry, no timer.
4. **Where it is cached.** In `UserWorkspaces` (app/src/workspaces/user_workspaces/team_workspace_settings.rs:814-831):
   ```rust
   None => match self.current_workspace_mut() {
       Some(workspace) => workspace.feature_model_choice = models,
       None => self.set_workspaceless_models_by_feature(models),
   },
   ```
   With no workspace (this build) it goes to `workspaceless_models_by_feature: Option<ModelsByFeature>` (user_workspaces/mod.rs:129-132, 266-268), which is **memory only** (initialised `None` in `new`, mod.rs:243; no writer other than the setter). So the list is lost on restart and must be re-fetched each start. (With a real workspace it lives on `Workspace.feature_model_choice`, persisted with the workspace in sqlite - mod.rs:248-251. The old private-preferences key `"AvailableLLMs"` (`MODELS_BY_FEATURE_CACHE_KEY`, llms.rs:282) is only read once for migration, mod.rs:1740-1759, and only if a workspace exists.)
5. **Fallback when the fetch fails or never happens** (this is today's behaviour): `feature_model_choice_for_scope` returns `ModelsByFeature::default()` (team_workspace_settings.rs:792-805) = hard-coded (llms.rs:733-805, 708-731):
   | feature | id | display_name | vision |
   |---|---|---|---|
   | agent_mode | `auto` | `auto (cost-efficient)` | true |
   | coding | `auto` | `auto (responsive)` | true |
   | cli_agent | `cli-agent-auto` | `auto` | false |
   | computer_use | `computer-use-agent-auto` | `auto` | true |
   all with `provider: Unknown`, `host_configs: {}`, `disable_reason: None`, `context_window` all zero. **AI is not disabled** by a missing catalogue; the picker shows the single `auto (cost-efficient)` entry (plus any user-defined custom-endpoint models, see A.5) and requests carry model id `auto`.
6. **`free_available_models`** (`FreeAvailableModels`, crates/graphql/src/api/queries/free_available_models.rs; app side ai.rs:2906-2944): only reached through `refresh_public_models`, i.e. `refresh_available_models` when `!is_logged_in()` (llms.rs:2044-2054). `is_logged_in()` is always true in this build, so it is **never called**.
7. **Picker open does not fetch.** The picker reads `LLMPreferences::get_base_llm_choices_for_agent_mode[_for_team_uid]` (llms.rs:1085-1111): server choices, then `custom_llm_choices` (user's custom endpoints), then local custom routers. No network.

### A.4 Where the selected model id lives and how it reaches the request

- Per-pane override: `LLMPreferences.base_llm_for_terminal_view: HashMap<EntityId, LLMId>` (llms.rs:827), written by `update_preferred_agent_mode_llm_for_team_uid` (llms.rs:1766-1794; removes the override when the pick equals the profile default) and persisted via the app snapshot (`trigger_snapshot_save` -> `ctx.dispatch_global_action("workspace:save_app", ())`, llms.rs:1899-1901; `get_base_llm_override` serialises it, llms.rs:2301-2312).
- Profile default: `AIExecutionProfile.base_model: Option<LLMId>` in `AIExecutionProfilesModel` (written by `update_active_profile_base_model`, llms.rs:1797-1830; `coding_model`, `cli_agent_model`, `computer_use_model`, `context_window_limit` likewise). Storage of profiles: see B5(f).
- Resolution: `LLMPreferences::get_active_base_model(scope, app, Some(terminal_view_id))` (llms.rs:909-963): pane override if still usable -> profile `base_model` if usable -> `fallback_llm_info` (server default if usable, else first usable server choice, else first custom-endpoint model, else the server default even if disabled; llms.rs:998-1007).
- Request: `active_base_model_id(scope, terminal_surface_id, app)` in app/src/ai/blocklist/controller.rs:4702-4712 reads it; it ends up as `params.model` and is written at app/src/ai/agent/api/impl.rs:71-78:
  ```rust
  model_config: Some(api::request::settings::ModelConfig {
      base: params.model.into(),
      cli_agent: params.cli_agent_model.into(),
      computer_use_agent: params.computer_use_model.into(),
      base_model_context_window_limit: params.context_window_limit.unwrap_or(0),
      ..Default::default()
  }),
  ```
  So the server sees `base`, `cli_agent`, `computer_use_agent` ids (default build: `auto`, `cli-agent-auto`, `computer-use-agent-auto`) and `base_model_context_window_limit` (0 = not set).

### A.5 Per-model gating that can hide or disable a server-provided model

- **`disableReason` non-null -> row shown but unselectable** with a tooltip (`ModelPickerChoice::is_selectable`, app/src/terminal/input/models/data_source.rs:152-155; `is_disabled`/`tooltip` 797-805; texts llms.rs:303-313). Exception: `REQUIRES_UPGRADE` is treated as enabled when the user has a BYO key for that provider (data_source.rs:193-199). Disabled rows sort after enabled ones (data_source.rs:157-159, 213). `ADMIN_DISABLED`, unknown strings (`Unavailable`) and `REQUIRES_UPGRADE` without key also clear a stored selection (llms.rs:324-330, 2203-2209). -> always send `null`.
- **Hidden entirely**: ids starting with `custom-router:cloud:` are filtered when `FeatureFlag::CustomModelRouters` is off (llms.rs:1098-1108; the flag is on in the default feature set, Cargo.toml `custom_model_routers`), and `is_model_allowed_for_scope` hides only *client-side custom endpoint* models when the team forbids them (llms.rs:206-214) - not server models. Nothing else filters server choices: `provider: UNKNOWN`, empty `hostConfigs`, `spec: null`, `visionSupported: false` and a zero context window do **not** hide a model.
- **`provider`**: only drives the icon (`llm.provider.icon().unwrap_or(Icon::Agent)`, llms.rs:274), the BYO-key badge logic, and (for `OPENAI`) the configurable-context-window / long-context warning rules below. `UNKNOWN` is the safest neutral value.
- **`hostConfigs`**: only used for Bedrock / Gemini-Enterprise icons, and only when the workspace enables those credentials (llms.rs:216-250). `[]` is fine (the built-in defaults use an empty map).
- **`visionSupported`**: `LLMPreferences::vision_supported*` (llms.rs:2277-2294) gates image attachment for the active model. Set `true` if the backend accepts images.
- **`contextWindow`**: `has_configurable_context_window` = `is_configurable && max > 0 && (provider != OpenAI || GPTConfigurableContextWindow flag)` (app/src/ai/execution_profiles/mod.rs:201-208); only then is a user-chosen limit sent (clamped to `[min,max]`, mod.rs:170-181), otherwise `base_model_context_window_limit` is 0. Zeros are harmless (defaults use them). A stored `context_window_limit` is cleared when the model is not configurable (llms.rs:2210-2216).
- **Names**: an `id` or `displayName` containing `auto` (case-insensitive) is classed as an "auto" model - generic agent icon and sorted to the top (`is_auto`, app/src/ai/execution_profiles/model_menu_items.rs:23-26; `order_model_choices`, data_source.rs:259-288). `description` is appended in parentheses in the chip label (`menu_display_name`, llms.rs:509-524). `baseModelName` + `reasoningLevel` group reasoning variants (model_menu_items.rs:28-33).
- **BYOK / custom endpoints are enabled client-side by default with no workspace**: `is_byo_api_key_enabled` -> `FeatureFlag::SoloUserByok.is_enabled()` (true) and `is_byo_endpoint_enabled` -> `unwrap_or(true)` (app/src/workspaces/user_workspaces/billing_workspace_settings.rs:169-195). So the user can already add custom OpenAI-compatible endpoints in settings; those models appear in the picker with `id` = the endpoint model's `config_key` (llms.rs:829-836) and are sent in `Request.settings.custom_model_providers` / `api_keys` - the server will see ids it never advertised.

---

## B. Gating (item 8)

### B.1 `AISettings::is_any_ai_enabled` (app/src/settings/ai.rs:2277-2288, includes patch 0005's server check)

```rust
pub fn is_any_ai_enabled(&self, app: &AppContext) -> bool {
    // Disable AI for anonymous and logged-out users.
    let is_anonymous_or_logged_out = AuthStateProvider::as_ref(app)
        .get()
        .is_anonymous_or_logged_out();

    *self.is_any_ai_enabled
        // Without a server to talk to, every AI feature would only fail.
        && warp_core::channel::ChannelState::is_server_configured()
        && !is_anonymous_or_logged_out
        && !self.is_ai_disabled_due_to_remote_session_org_policy(app)
}
```
Inputs:
1. Setting `agents.warp_agent.is_any_ai_enabled`, default `true`, `SyncToCloud::Globally` (ai.rs:1225-1234). Cloud sync never runs here (no `CloudPreferencesSyncer::handle_user_fetched`), so only the local value matters.
2. `ChannelState::is_server_configured()` (crates/warp_core/src/channel/state.rs:186-195) - true once `WARP_SERVER_ROOT_URL` / `--server-root-url` was accepted (warp.log: `server_configured: true`). Otherwise `log_server_configuration` warns "no companion server configured; AI features are off" (app/src/lib.rs:777-787).
3. `is_anonymous_or_logged_out()` = `!self.is_logged_in() || self.is_user_anonymous().unwrap_or(true)` (crates/warp_server_auth/src/auth_state.rs:370-372). Placeholder: `is_logged_in()` = `credentials.is_some()` -> true (`set_credentials(Some(Self::test_credentials()))`, auth_state.rs:124-130); `is_user_anonymous()` = `anonymous_user_type().is_some() && linked_at().is_none()` (crates/warp_server_auth/src/user.rs:209-211) with `anonymous_user_type: None` (user.rs:183, inherited by `User::local`) -> false. **Passes.**
4. `is_ai_disabled_due_to_remote_session_org_policy` (ai.rs:2261-2275): only when the focused terminal has remote (ssh) blocks; then `!user_workspaces.is_ai_allowed_in_remote_sessions(&scope)`, which returns `true` (allowed) when `scope.team_uid().is_none() && self.current_workspace().is_none()` (team_workspace_settings.rs:933-939). **Passes.**

Agent submit path additionally requires `FeatureFlag::AgentMode.is_enabled() && AISettings::is_any_ai_enabled(ctx) && ai_input_model.is_ai_input_enabled()` (app/src/terminal/input.rs:14087-14090). When `is_any_ai_enabled` flips false the input is locked to shell mode (input.rs:7573-7582).

### B.2 Request limit / quota

**Storage.** `AIRequestUsageModel` (app/src/ai/request_usage_model.rs:234-253): `request_limit_info: RequestLimitInfo`, `bonus_grants`, `workspace_allowances`, `server_availability: ServerAvailabilityState` (from `GetAICreditAvailability`). On construction it reads a disk cache (private user preferences key `"AIRequestLimitInfo"`, request_usage_model.rs:74, 204-210, 282-286) or falls back to `RequestLimitInfo::default()` (request_usage_model.rs:120-141):
```rust
limit: 150, num_requests_used_since_refresh: 0, ... next_refresh_time: now + 30 days,
is_unlimited: false, request_limit_refresh_duration: Monthly, is_unlimited_voice: false,
voice_request_limit: 10000, ... is_unlimited_codebase_indices: false, max_codebase_indices: 3,
max_files_per_repo: 5000, embedding_generation_batch_size: 100,
```
So **before any server answer the client believes it has 150 requests, 0 used -> nothing is gated today.**

A second, independent holder is the legacy "Warp AI" panel model `ai_assistant::Requests` (app/src/ai_assistant/requests.rs:110-143) with its own cache key `"AIAssistantRequestLimitInfo"` (requests.rs:25). It is the source of the **one `GetRequestLimitInfo` seen at idle start**: it fetches in `new` only `if cached_request_limit_info.is_none() && is_logged_in()` (requests.rs:132-140). Once the server answers successfully the value is cached and **this startup request disappears on later starts**.

**When `AIRequestUsageModel` refreshes** (`refresh_request_usage[_async]`, request_usage_model.rs:326-362; returns early if `!is_logged_in()`): after every agent response stream finishes (app/src/ai/blocklist/controller.rs:4431-4433); on Enter when an alert blocks AI, rate-limited to once per 10 s (app/src/terminal/input.rs:15037-15053); on selecting Settings > agent profiles page (app/src/settings_view/agent_profiles_page.rs:1819-1825); `on_user_fetched` (auth_manager.rs:467-469, never here); misc billing/workflow/command-search paths. **No timer.** On failure: `log::warn!("Failed to retrieve request limit info: {e:#}")` and the previous value is kept (request_usage_model.rs:349-352).
On success `update_request_limit_info` (request_usage_model.rs:369-384) caches it and calls `AISettings::update_quota_info` (settings/ai.rs:2522+), where `is_quota_exceeded = !is_unlimited && used >= limit` feeds the quota-reset banner history.

**Every place that blocks/degrades on it:**
- `requests_remaining()` (request_usage_model.rs:525-534):
  ```rust
  if self.next_refresh_time() <= Utc::now() || self.is_unlimited() {
      self.request_limit_info.limit
  } else {
      self.request_limit_info.limit.saturating_sub(self.request_limit_info.num_requests_used_since_refresh)
  }
  ```
  **Gotcha:** with `isUnlimited: true` the remaining count is `limit` itself, so `isUnlimited: true, requestLimit: 0` means **zero remaining = out of requests**. "Not limited" therefore = `isUnlimited: true` **and** `requestLimit > 0` (and `requestsUsedSinceLastRefresh: 0` for tidy display; `request_percentage_used` divides by `limit`, request_usage_model.rs:658-660).
- `has_any_ai_remaining(scope, ctx)` (request_usage_model.rs:543-548): if a `GetAICreditAvailability` decision exists it wins (`available: true` -> allowed regardless of the limit info, 551-565); otherwise `has_any_ai_remaining_before_server_decision` (606-652) = base requests remaining || bonus credits || workspace overages/PAYG/auto-reload || usable BYO key/endpoint.
- `PromptAlertView::determine_state` (app/src/ai/blocklist/prompt/prompt_alert.rs:255-307): `NoConnection` if `!NetworkStatus::is_online()`; anonymous soft/hard gates only if `is_anonymous_user_feature_gated()` (false here); server availability if present; delinquency (needs a workspace); else `NoAlert` if `has_any_ai_remaining`, else out-of-credits presentation (`RequestLimitReached` etc.). `does_alert_block_ai_requests` (prompt_alert.rs:535-549) - every state except `NoAlert` and the anonymous soft gate **blocks submission**: app/src/terminal/input.rs:15033-15055 returns before sending.
- Other `has_any_ai_remaining` consumers that silently no-op when false: zero-state prompt suggestions (input.rs:6556-6563), accepting a prompt suggestion (app/src/terminal/view.rs:10776-10784), code-review comment actions (app/src/code_review/comment_list_view.rs:313, 931, 943), legacy AI panel (app/src/ai_assistant/panel.rs:918, transcript.rs:822), buy-credits banner (`compute_buy_addon_credits_banner_display_state`, request_usage_model.rs:789-866 - hidden unless a workspace purchase policy allows purchases, so never shown here).
- `has_base_plan_requests_remaining` also feeds `maybe_refresh_ai_overages` (controller.rs:4463-4490, needs a workspace) and a settings widget (app/src/settings_view/warp_agent_page.rs:1389).

**Query text (RECONSTRUCTED; size-checked against the wire, section 0).** The comment block in crates/graphql/src/api/queries/get_request_limit_info.rs:9-66 is **stale**: the real selection follows the structs - `WorkspaceInfo` (get_request_limit_info.rs:78-84: `uid`, `bonusGrantsInfo`, `includedUsageInfo` in that order), `RequestLimitInfo` (crates/graphql/src/api/ai.rs:51-67: 14 fields incl. `includedUsageCents`, `usageCentsUsedSinceLastRefresh`, voice and codebase fields the comment omits), `BonusGrant` (billing.rs:50-63: adds `usageCentsGranted`, `usageCentsRemaining`), and `UserFacingError` selects the full `error` union + `responseContext` (crates/graphql/src/api/error.rs:7-33), not just `message`.

```graphql
query GetRequestLimitInfo($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        workspaces {
          uid
          bonusGrantsInfo {
            grants {
              createdAt
              costCents
              expiration
              grantType
              scope
              reason
              userFacingMessage
              requestCreditsGranted
              requestCreditsRemaining
              usageCentsGranted
              usageCentsRemaining
            }
            spendingInfo {
              currentMonthCreditsPurchased
              currentMonthPeriodEnd
              currentMonthSpendCents
            }
          }
          includedUsageInfo {
            includedUsageCredits
            usageCreditsUsedSinceLastRefresh
            includedUsageCents
            usageCentsUsedSinceLastRefresh
            nextRefreshTime
          }
        }
        requestLimitInfo {
          isUnlimited
          nextRefreshTime
          requestLimit
          requestsUsedSinceLastRefresh
          includedUsageCents
          usageCentsUsedSinceLastRefresh
          requestLimitRefreshDuration
          isUnlimitedVoice
          voiceRequestLimit
          voiceRequestsUsedSinceLastRefresh
          isUnlimitedCodebaseIndices
          maxCodebaseIndices
          maxFilesPerRepo
          embeddingGenerationBatchSize
        }
        bonusGrants {
          createdAt
          costCents
          expiration
          grantType
          scope
          reason
          userFacingMessage
          requestCreditsGranted
          requestCreditsRemaining
          usageCentsGranted
          usageCentsRemaining
        }
      }
    }
    ... on UserFacingError {
      error {
        __typename
        ... on PlatformError {
          message
          detail
          info {
            errorMessage
            code
            httpStatus
            userFacingMessages {
              format
              message
            }
            detail
            retryable
            isUserError
            metadata {
              key
              value
            }
            debug
            metricsCategory
            traceId
          }
        }
        ... on SharedObjectsLimitExceeded {
          limit
          objectType
          message
        }
        ... on PersonalObjectsLimitExceeded {
          limit
          objectType
          message
        }
        ... on AccountDelinquencyError {
          message
        }
        ... on GenericStringObjectUniqueKeyConflict {
          message
        }
        ... on BudgetExceededError {
          message
        }
        ... on PaymentMethodDeclinedError {
          message
        }
        ... on InvalidAttachmentError {
          message
        }
        message
      }
      responseContext {
        serverVersion
      }
    }
  }
}
```

**Minimal "not limited" response:**
```json
{"data":{"user":{"__typename":"UserOutput","user":{
  "workspaces":[],
  "requestLimitInfo":{
    "isUnlimited":true,
    "nextRefreshTime":"2099-01-01T00:00:00Z",
    "requestLimit":1000000,
    "requestsUsedSinceLastRefresh":0,
    "includedUsageCents":null,
    "usageCentsUsedSinceLastRefresh":null,
    "requestLimitRefreshDuration":"MONTHLY",
    "isUnlimitedVoice":true,
    "voiceRequestLimit":1000000,
    "voiceRequestsUsedSinceLastRefresh":0,
    "isUnlimitedCodebaseIndices":true,
    "maxCodebaseIndices":1000,
    "maxFilesPerRepo":100000,
    "embeddingGenerationBatchSize":100},
  "bonusGrants":[]}}}}
```
- All 12 non-`Option` fields of `requestLimitInfo` are required; `includedUsageCents` / `usageCentsUsedSinceLastRefresh` are nullable.
- Ints are cast `as usize` (app/src/ai_assistant/mod.rs:159-181) - never send negatives.
- Voice uses the same `limit`-when-unlimited rule (request_usage_model.rs:895-902) -> `voiceRequestLimit > 0`.
- `maxFilesPerRepo` / `maxCodebaseIndices` / `embeddingGenerationBatchSize` feed codebase-index limits (`codebase_context_limits`, request_usage_model.rs:669-681); `isUnlimitedCodebaseIndices: true` -> no index cap. Keep `embeddingGenerationBatchSize > 0`.
- `workspaces: []` is fine (only iterated, ai.rs:2689-2724). If you do send one, each needs `uid` (string), `bonusGrantsInfo: {"grants": [], "spendingInfo": null}`, `includedUsageInfo: null` (exact shape tested in get_request_limit_info_tests.rs:6-10). A grant object, if ever sent: `{"createdAt":"<Time>","costCents":0,"expiration":null,"grantType":"ANY","scope":"USER","reason":"","userFacingMessage":null,"requestCreditsGranted":0,"requestCreditsRemaining":0,"usageCentsGranted":null,"usageCentsRemaining":null}`.
- A `UserFacingError` answer -> `Err(get_user_facing_error_message(e))`; other typename -> `Err("failed to get request limit info")` (ai.rs:2740-2746).

### B.3 Feature flags, onboarding, anonymous gates

- Flags are **compile-time cargo features** mapped in `enabled_features()` (app/src/features.rs:23-573), plus `RELEASE_FLAGS` when `ChannelState::is_release_bundle()` (features.rs:28-30; crates/warp_features/src/lib.rs:1125-1139), minus `LOCAL_BUILD_DISABLED_FLAGS` under `skip_login` (features.rs:567-569; warp_features/src/lib.rs:1146-1214). `Channel::Oss` adds nothing (app/src/bin/oss.rs; `DEBUG_FLAGS` only with debug assertions). Runtime resolution: `overrides -> USER_PREFERENCE_MAP -> FLAG_STATES` (warp_features/src/lib.rs:1231-1234); server experiments could set preferences but `handle_experiments_fetched` only runs from `on_user_fetched`.
- AI-relevant flags **on** by default (app/Cargo.toml `default`, lines 511-726): `agent_mode`, `agent_view`, `agent_view_block_context`, `agent_view_conversation_list_view`, `inline_model_selector`, `inline_profile_selector`, `multi_profile`, `file_backed_execution_profiles`, `api_key_management`, `solo_user_byok`, `custom_model_routers`, `chatgpt_subscription`, `supergrok`, `gemini_enterprise`, `ai_rules`, `suggested_rules`, `mcp_server`, `mcp_oauth`, `file_based_mcp`, `list_skills`, `bundled_skills`, `ask_user_question`, `agent_harness`, `acp_harness`, `agent_mode_computer_use`, `web_search_ui`, `web_fetch_ui`, `image_as_context`, `read_image_files`, `remote_codebase_indexing` (which implies `full_source_code_embedding`, Cargo.toml:842), `conversation_api`, `conversation_artifacts`, `conversations_as_context`, `agent_onboarding`, `agent_tips`, `context_window_usage_v2`, `validate_autosuggestions`, `allow_ignoring_input_suggestions`.
  **Not** in the default set (so off): `predict_am_queries`, `prompt_suggestions_via_maa`, `cross_repo_context`, `agent_mode_evals`, `local_computer_use`, `local_claude_codex_child_harnesses`.
  Forced **off** by patch 0003 (`LOCAL_BUILD_DISABLED_FLAGS`): all `Cloud*`/`Oz*`/`Ambient*`/handoff flags incl. `CloudConversations`, `CloudMode*`, `WarpManagedSecrets`; `TeamApiKeys`, `UsageBasedPricing`, `BillingAndUsagePageV2`, `CreditEquivalentBillingUsage`; `Autoupdate*`, `CrashReporting`, `AccountFirstOnboarding`, `HOAOnboardingFlow`, `ForceLogin`.
- **Onboarding**: never shown (A.0 point 3). `AgentOnboarding` is on but both entry points require a logged-out start or `!is_onboarded`.
- **Anonymous / login gates**: every one keys off `is_anonymous_or_logged_out()` / `is_user_anonymous()` / `is_anonymous_user_feature_gated()` (auth_state.rs:370-372, 426-431, 443-455) - all false for the placeholder. `AuthManager::attempt_login_gated_feature` only emits when `is_anonymous_or_logged_out()` (auth_manager.rs:760-773). Anonymous request-limit gates (`AnonymousUserRequestLimitSoftGate/HardGate`) are behind `is_anonymous_user_feature_gated()` (prompt_alert.rs:270-284). **None apply.**
- **Workspace/billing settings with no workspace** (the state of this build): AI in remote sessions allowed (B.1); `is_ai_autonomy_allowed` -> true (`current_workspace().is_none_or(..)`, team_workspace_settings.rs:901-921); BYO keys/endpoints enabled (A.5); delinquency/overage checks all `current_workspace().is_some_and(..)` -> false.
- What the patches changed that touches gating: 0002 (`Credentials::Test` -> bearer token, crates/warp_server_client/src/auth/session.rs:281-287; placeholder user, auth_state.rs:189-200); 0003 (flag list above); 0005 (`is_server_configured()` term in `is_any_ai_enabled`; `has_warp_accounts()`; settings pages hidden via `SettingsSection::is_available`).

### B.4 The six startup operations

Common failure plumbing: non-200 -> `GraphQLError::HttpError { status, body }` (client.rs:206-210) -> `anyhow` error; display `received non-OK response code 404 Not Found`. `report_error!` logs at ERROR when the error `is_actionable()` (4xx other than 408/429 is; 5xx/408/429 are WARN - client.rs:62-76, crates/warp_errors/src/lib.rs:56-68); nothing is sent anywhere (no crash reporting). **None of the six retries on a timer, shows a toast, or gates AI.** Observed log lines are from `/home/user/Tmp/warp-local/build/pkg-stub/warp.log`.

#### GetConversationUsage (x2 at start)
- Call site: `UsageHistoryModel::fetch_next_page` (app/src/settings_view/billing_and_usage/usage_history_model.rs:91-139), `get_conversation_usage_history(Some(30), Some(limit), last_updated_end_timestamp)`, `PAGE_SIZE = 20`. Fired from the constructors of **both** billing pages ("On page init", app/src/settings_view/billing_and_usage_page.rs:339-344 and billing_and_usage_page_v2.rs:397-401), which are built at startup even though the section is hidden -> the 2 requests. Variables: `{"requestContext":{...},"days":30,"limit":20,"lastUpdatedEndTimestamp":null}`.
- Failure: `report_error!(e.context("Failed to fetch conversation usage"))`, `is_loading = false` (usage_history_model.rs:131-134). (No such line appears in the observed warp.log; UNKNOWN why - possibly the page model is dropped before the callback. Harmless either way.) No retry.
- Query (RECONSTRUCTED, size-checked; the comment in get_conversation_usage.rs:8-58 omits `contextWindowSegments` and orders fields differently):

```graphql
query GetConversationUsage($requestContext: RequestContext!, $days: Int, $limit: Int, $lastUpdatedEndTimestamp: Time) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        conversationUsage(days: $days, limit: $limit, lastUpdatedEndTimestamp: $lastUpdatedEndTimestamp) {
          conversationId
          lastUpdated
          title
          usageMetadata {
            contextWindowUsage
            contextWindowSegments {
              segmentType
              tokenCount
            }
            creditsSpent
            platformCreditsSpent
            totalBilledCostInCents
            totalPlatformCostInCents
            summarized
            tokenUsage {
              modelId
              totalTokens
            }
            warpTokenUsage {
              modelId
              totalTokens
              tokenUsageByCategory {
                category
                tokens
              }
            }
            byokTokenUsage {
              modelId
              totalTokens
              tokenUsageByCategory {
                category
                tokens
              }
            }
            toolUsageMetadata {
              runCommandStats {
                count
              }
              runCommandsExecuted
              readFilesStats {
                count
              }
              searchCodebaseStats {
                count
              }
              grepStats {
                count
              }
              fileGlobStats {
                count
              }
              callMcpToolStats {
                count
              }
              readMcpResourceStats {
                count
              }
              suggestPlanStats {
                count
              }
              suggestCreatePlanStats {
                count
              }
              writeToLongRunningShellCommandStats {
                count
              }
              applyFileDiffStats {
                count
                linesAdded
                linesRemoved
                filesChanged
              }
              readShellCommandOutputStats {
                count
              }
              useComputerStats {
                count
              }
            }
          }
        }
      }
    }
  }
}
```

- Neutral response: `{"data":{"user":{"__typename":"UserOutput","user":{"conversationUsage":[]}}}}` (fewer than `limit` entries -> `has_more_entries = false`, usage_history_model.rs:122-123).

#### GetRequestLimitInfo (x1 at start, only while uncached) - see B.2
- Startup call site: `ai_assistant::Requests::new` (app/src/ai_assistant/requests.rs:132-140). Failure: `log::warn!("Failed to retrieve initial request limit info: {e:#}")` (requests.rs:163-165); observed: `[WARN] Failed to retrieve initial request limit info: received non-OK response code 404 Not Found`. Default 150/0 stays in force. Later call sites: B.2.

#### GetAvailableHarnesses (x1)
- Call site: `HarnessAvailabilityModel::refresh` (app/src/ai/harness_availability.rs:438-463), called from `new` (166) and re-run on `NetworkStatusChanged{Online}`, `AuthManagerEvent::AuthComplete`, `UserWorkspacesEvent::TeamsChanged` (138-160). Guard: `is_logged_in()`.
- Failure: `report_error!(e.context("Failed to fetch available harnesses"))`; observed `[ERROR] Failed to fetch available harnesses: received non-OK response code 404 Not Found`. Keeps the cached list or `default_harnesses()` = Oz enabled, no models (harness_availability.rs:68-75).
- Effect of the list: only cloud-agent / harness-selector UI (`should_show_harness_selector` needs `len() > 1`, 183-185; `has_any_enabled_harness` gates *cloud agent* start, app/src/terminal/input.rs:14101-14110). Local agent mode does not consult it. A successful answer is cached in private preferences (`me.cache(ctx)`, 452, 465-473).
- Query (RECONSTRUCTED, size-checked):

```graphql
query GetAvailableHarnesses($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        availableHarnesses {
          harnesses {
            harness
            displayName
            enabled
            availableModels {
              id
              displayName
              reasoningLevel
            }
          }
        }
      }
    }
  }
}
```

- Neutral response - mirror the built-in default rather than an empty list (an empty list makes `has_any_enabled_harness()` false):
  `{"data":{"user":{"__typename":"UserOutput","user":{"availableHarnesses":{"harnesses":[{"harness":"OZ","displayName":"Warp","enabled":true,"availableModels":[]}]}}}}}`
  (`displayName` for Oz is overwritten client-side, harness_availability.rs:486-498). An empty `harnesses: []` is also valid JSON for the struct. `availableModels[]` items would be `{"id":"<string>","displayName":"...","reasoningLevel":null}`. Unknown `harness` strings -> `Other` -> once-per-run `report_error!` (ai.rs:4429-4436).

#### GetChatGPTConnection (x2)
- Call sites: `ChatGPTSubscriptionModel::refresh` (app/src/ai/chatgpt_subscription.rs:83-97) called at app init when `FeatureFlag::ChatGPTSubscription` is on (app/src/lib.rs:1983-1987) and again from the Warp Agent settings page constructor (app/src/settings_view/warp_agent_page.rs:1181-1184: "re-check it whenever the page is opened"). Also after a link attempt / disconnect.
- Failure: `log::warn!("Failed to refresh ChatGPT connection: {e:#}")`; status stays `Unknown`. Observed twice at WARN.
- Success with `chatgptConnection: null` -> `ChatGPTConnectionStatus::NotConnected` -> `ApiKeyManager::set_chatgpt_connection_status` -> `ApiKeyManagerEvent::ChatGPTConnectionUpdated` -> `LLMPreferences::refresh_models_if_chatgpt_subscription_changed` records `Some(false)` and returns (llms.rs:2073-2079). No model refetch as long as the answer never changes.
- Query (RECONSTRUCTED, size-checked; the in-file comment is stale about the error fragment):

```graphql
query GetChatGPTConnection($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        chatgptConnection {
          email
          connectedAt
          tokenSharingActive
        }
      }
    }
    ... on UserFacingError {
      error {
        __typename
        ... on PlatformError {
          message
          detail
          info {
            errorMessage
            code
            httpStatus
            userFacingMessages {
              format
              message
            }
            detail
            retryable
            isUserError
            metadata {
              key
              value
            }
            debug
            metricsCategory
            traceId
          }
        }
        ... on SharedObjectsLimitExceeded {
          limit
          objectType
          message
        }
        ... on PersonalObjectsLimitExceeded {
          limit
          objectType
          message
        }
        ... on AccountDelinquencyError {
          message
        }
        ... on GenericStringObjectUniqueKeyConflict {
          message
        }
        ... on BudgetExceededError {
          message
        }
        ... on PaymentMethodDeclinedError {
          message
        }
        ... on InvalidAttachmentError {
          message
        }
        message
      }
      responseContext {
        serverVersion
      }
    }
  }
}
```

- Neutral response: `{"data":{"user":{"__typename":"UserOutput","user":{"chatgptConnection":null}}}}`. (Connected shape: `{"email":null,"connectedAt":"<Time>","tokenSharingActive":false}`.)

#### UserGithubInfo (x2)
- Call site: `UpdateEnvironmentForm::fetch_github_repos_internal` (app/src/settings_view/update_environment_form.rs:1304-1394) via `IntegrationsClient::get_user_github_info` (app/src/server/server_api/integrations.rs:280-288); triggered from the environment form / environments page constructors (update_environment_form.rs:619, 679; environments_page.rs:477, 908, 2014). The Environments section is unavailable in this build but its views are still constructed.
- Failure: `debug!("Failed to load GitHub repos: {e}")` + an inline message inside the (hidden) form: "Couldn't load GitHub repos. You can paste repo URL(s), or retry." (update_environment_form.rs:1372-1379). `Unknown` typename -> same message. No retry.
- Root field is `userGithubInfo`, **not** `user`; union `GithubAuthRequiredOutput | GithubConnectedOutput | UserFacingError` (schema.graphql:5143).
- Query (RECONSTRUCTED, size-checked):

```graphql
query UserGithubInfo($requestContext: RequestContext!) {
  userGithubInfo(requestContext: $requestContext) {
    __typename
    ... on GithubConnectedOutput {
      username
      installedRepos {
        owner
        repo
        isPublic
      }
      appInstallLink
    }
    ... on GithubAuthRequiredOutput {
      authUrl
      txId
      appInstallLink
    }
  }
}
```

- Neutral response ("connected, no repos" - produces no auth URL that the UI could open):
  `{"data":{"userGithubInfo":{"__typename":"GithubConnectedOutput","username":null,"installedRepos":[],"appInstallLink":""}}}`
  Literal "not connected" alternative: `{"data":{"userGithubInfo":{"__typename":"GithubAuthRequiredOutput","authUrl":"","txId":"0","appInstallLink":""}}}` (`txId` is an `ID` -> string). Either is harmless; leaving it at 404 is also harmless (debug log only).

#### GetReferralInfo (x1)
- Call site: `ReferralThemeStatus::query_referral_status` (app/src/referral_theme_status.rs:69-82), run once per workspace view construction (app/src/workspace/view.rs:2965-2970). Guard: `is_logged_in()`. Patch 0005 removed the UI entry points, not this call. (Also the Referrals settings page, app/src/settings_view/referrals_page.rs:243, hidden.)
- Failure: `safe_info!("Unable to retrieve user referral info")` (referral_theme_status.rs:128-133). INFO only.
- Success handling: `numberClaimed > 0` unlocks a theme; `usize::try_from(number_claimed).expect("Negative referral count")` (app/src/server/server_api/referral.rs:56-57) - **a negative `numberClaimed` panics the client**. `isReferred: false` is stored once in private preferences.
- Query (RECONSTRUCTED, size-checked):

```graphql
query GetReferralInfo($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        referrals {
          referralCode
          numberClaimed
          isReferred
        }
      }
    }
  }
}
```

- Neutral response: `{"data":{"user":{"__typename":"UserOutput","user":{"referrals":{"referralCode":"","numberClaimed":0,"isReferred":false}}}}}`

#### (not seen at idle, but closely related) GetAICreditAvailability
- `AIRequestUsageModel::request_availability_refresh` (request_usage_model.rs:410-428), guard `is_logged_in()`, single-flight. Triggers: see B5. Failure: `log::warn!("Failed to refresh AI credit availability: {e:#}")`, last-known-good kept (request_usage_model.rs:403-406) - i.e. `None` -> local fallback rules.
- Query (RECONSTRUCTED; predicted body 1793 bytes):

```graphql
query GetAICreditAvailability($requestContext: RequestContext!) {
  user(requestContext: $requestContext) {
    __typename
    ... on UserOutput {
      user {
        aiCreditAvailability {
          available
          denialReason
          creditSource
        }
      }
    }
    ... on UserFacingError {
      error {
        __typename
        ... on PlatformError {
          message
          detail
          info {
            errorMessage
            code
            httpStatus
            userFacingMessages {
              format
              message
            }
            detail
            retryable
            isUserError
            metadata {
              key
              value
            }
            debug
            metricsCategory
            traceId
          }
        }
        ... on SharedObjectsLimitExceeded {
          limit
          objectType
          message
        }
        ... on PersonalObjectsLimitExceeded {
          limit
          objectType
          message
        }
        ... on AccountDelinquencyError {
          message
        }
        ... on GenericStringObjectUniqueKeyConflict {
          message
        }
        ... on BudgetExceededError {
          message
        }
        ... on PaymentMethodDeclinedError {
          message
        }
        ... on InvalidAttachmentError {
          message
        }
        message
      }
      responseContext {
        serverVersion
      }
    }
  }
}
```

- "Always available" response: `{"data":{"user":{"__typename":"UserOutput","user":{"aiCreditAvailability":{"available":true,"denialReason":"NONE","creditSource":"BASE_LIMIT"}}}}}` (`creditSource` nullable). Once stored, `available: true` short-circuits every quota check (request_usage_model.rs:556-558) and `PromptAlertState::NoAlert` (prompt_alert.rs:316-318). Avoid `creditSource: "AMBIENT_BONUS_GRANT"` (treated as not funding interactive requests, request_usage_model.rs:825-835).

---

## C. GraphQL transport leftovers (item 9)

1. **Introspection / persisted queries / APQ / batching / GET**: none. The only HTTP GraphQL path is `build_graphql_request` (crates/graphql/src/client.rs:109-151): `client.post(&graphql_endpoint).json(&operation)` - one operation per POST, full query text every time, no `extensions`. `grep -rn "IntrospectionQuery\|__schema\|persistedQuery\|sha256Hash\|extensions"` over crates/graphql/src, crates/warp_server_client/src, app/src/server (non-test) returns nothing.
2. **Websocket subscriptions**: exactly one, `get_warp_drive_updates` (crates/graphql/src/api/subscriptions/{mod.rs,get_warp_drive_updates.rs}; graphql-ws protocol via `graphql-ws-client`, crates/graphql/Cargo.toml:30). Drive only; nothing AI-related uses a subscription.
3. **Body key names**: `query`, `variables`, `operationName`. cynic source is not on disk, so the `Operation` struct could not be read; evidence instead: (a) repo tests index the posted body with `body["query"]` and match `"variables": {...}` (app/src/server/server_api/ai_tests.rs:168-181, 332-346); (b) logstub extracted `operationName` from every captured body (`/home/user/Tmp/warp-local/tools/logstub/logstub.py:27`, values in requests.jsonl); (c) the 220-byte residual in section 0 equals `{"query":,"variables":,"operationName":""}` (42 bytes) + a 178-byte `requestContext` object, consistent with that key order. Headers: `Authorization: Bearer <token>` (client.rs:133-135), `Content-Type: application/json` (reqwest `.json`), plus any `authenticated_graphql.headers` / ambient headers (crates/warp_server_client/src/base_client.rs:458-497; none expected for a local interactive session) and `X-Warp-Team-Uid`-style header only for team-scoped sends (graphql_helpers.rs:60-76).
4. **Response handling differences** (client.rs:154-216 + crates/warp_server_client/src/graphql_helpers.rs:106-196):
   | server answer | client result | logging / effect |
   |---|---|---|
   | HTTP != 200 (e.g. 404 `{}`) | `GraphQLError::HttpError { status, body }` -> anyhow; body is **not** parsed | caller-specific (B.4). 401/403 only matter if `!is_auth_refresh_allowed()` (then error text becomes "server rejected authentication credentials"). A 401 **with header `X-Warp-Anonymous-Session-Rejected: true`** raises `AuthEvent::NeedsReauth` (client.rs:79-87, graphql_helpers.rs:128-134) - never send that header. |
   | HTTP 200, body not valid for `GraphQlResponse<Q>` (bad/missing fields, wrong enum, `{}`) | `GraphQLError::ResponseError(reqwest::Error)` ("Failed to deserialize GraphQL response: ...") | caller-specific; the **whole** response is lost |
   | HTTP 200 `{"data":null,"errors":[{"message":"..."}]}` | `Err(anyhow!("missing response data for <Op>: <messages joined by '; '>"))` (graphql_helpers.rs:171-193) | first `safe_error!("graphql response for {:?} had errors ...")` at ERROR (graphql_helpers.rs:151-155), then caller-specific |
   | HTTP 200 with both `data` and `errors` | `Ok(data)` - partial data is **used** | the ERROR log line above; `data` must still fully satisfy the struct |
   | any `errors[].message` containing `User not in context: Not found` | if auth refresh is allowed: `report_error!` + `AuthEvent::UserAccountDisabled`; else bail | **the server must never emit that string** (graphql_helpers.rs:156-168) |
   User-visible effect in all cases is whatever the individual caller does; the transport layer shows nothing itself.
5. **Strictness of cynic deserialisation** - UNVERIFIED on disk (cynic source absent); from memory of cynic 3.x codegen:
   - `QueryFragment` structs: unknown keys are ignored (`__Other` -> `IgnoredAny`); a **missing key is a `missing field` error even for `Option<T>` fields** (the generated visitor does `field.ok_or_else(|| Error::missing_field(..))` for every selected field) -> always send every selected field, with explicit `null` for nullable ones. The repo's own fixtures do exactly that (`"spendingInfo": null`, `"includedUsageInfo": null`, get_request_limit_info_tests.rs:8-9; `"responseContext": { "serverVersion": null }`, client_tests.rs:66).
   - `InlineFragments` enums: dispatch on `__typename` (client_tests.rs:51-54, 62-68); unknown typename -> the `#[cynic(fallback)]` variant; a missing `__typename` is an error.
   - `GraphQlResponse`: `data` and `errors` both optional, but a body with **neither** (e.g. `{}`) is rejected ("Either data or errors must be present...").
   - Any single failure anywhere fails the whole response (it is one serde pass: `response.json()`, client.rs:215).
   **Experiment to settle it** (cheap): in the stub, answer `GetReferralInfo` once without `isReferred`... (non-null, expect failure) and `GetChatGPTConnection` with `{"data":{"user":{"__typename":"UserOutput","user":{}}}}` (missing nullable key) and with an extra unknown key; look for `Failed to deserialize GraphQL response` vs. success in warp.log (`[WARN] Failed to refresh ChatGPT connection: ...` appears only on failure).


---

## B5. Other GraphQL operations on AI interaction

All paths are relative to `/home/user/Tmp/warp-local/upstream`. Line numbers are from the
**working tree as it is on disk now**, which is *not* the committed `HEAD` (see B5.0).
Nothing was built or run; every statement is from reading source. Items I could not
establish are marked **UNKNOWN** with an experiment.

Method: every GraphQL request goes through `ServerApi::send_graphql_request`
(`app/src/server/server_api.rs:619`) and the URL is built in
`crates/graphql/src/client.rs:120-125`
(`"{}{}/graphql/v2?op={}"`, op = cynic root struct name). I enumerated every
`X::build(variables)` site in `app/src/server/server_api/*.rs`,
`crates/warp_server_client/src/auth/mod.rs` and `app/src/ai/agent_sdk/environment.rs`
(the only places that build operations), then traced callers of each wrapper method back
to UI code and checked gates.

### B5.0 Three things that change the premises of this task

**(1) The working tree is not HEAD: it already starts the post-login pollers.**
`git status` in `upstream/` lists 18 uncommitted changes. One of them adds
`AuthManager::start_local_session`:

`app/src/auth/auth_manager.rs:308-314`
```rust
let Some(token) = credentials.login_token() else {
    #[cfg(feature = "skip_login")]
    if matches!(credentials, Credentials::Test) {
        self.start_local_session(ctx);
        return;
    }
```
`app/src/auth/auth_manager.rs:329-348`: if `ChannelState::is_server_configured()`, it calls
`SettingsInitializer::handle_user_fetched`, `TeamTesterStatus::initiate_data_pollers(false)`,
`CloudPreferencesSyncer::handle_user_fetched`, `AIRequestUsageModel::refresh_request_usage_async`.
`refresh_user` runs at every GUI start (`app/src/lib.rs:2659-2661`,
`user_is_logged_in.then_some(StartupUserAuthentication::RefreshUser)`).

So there are two states to plan for; I label them throughout:
- **HEAD** (commit 009381f, what the task brief describes): `refresh_user` returns early, no pollers.
- **WT** (working tree): pollers start at launch. `GetWorkspacesMetadataForUser` and
  `GetUpdatedCloudObjects` are sent at startup and every ~10 min.

`start_local_session` still does **not** call `LLMPreferences::update_feature_model_choices`,
does not emit `AuthManagerEvent::AuthComplete`, and does not call
`ServerApiProvider::handle_experiments_fetched` (compare `on_user_fetched`,
`auth_manager.rs:467-613`).

**(2) `GetFeatureModelChoices` is never sent by this build (HEAD or WT). Opening the model picker sends nothing.**
I was told this op is covered, so I only report the trigger. The only caller of
`get_feature_model_choices()` is `LLMPreferences::refresh_authed_models_for_team_uid`
(`app/src/ai/llms.rs:2002`). Its callers:
- `refresh_available_models` (`llms.rs:2044`), called only from `app/src/root_view.rs:183`
  (`refresh_onboarding_account_state`) and `app/src/root_view.rs:2191`
  (`create_agent_onboarding_view`);
- `refresh_models_if_chatgpt_subscription_changed` (`llms.rs:2081`), needs
  `ApiKeyManagerEvent::ChatGPTConnectionUpdated`; `ChatGPTSubscription` is in
  `LOCAL_BUILD_DISABLED_FLAGS` (`crates/warp_features/src/lib.rs:1191`).

`LLMPreferences::new` does not fetch in production:
`app/src/ai/llms.rs:897-903`
```rust
// In production, this is handled reactively (on auth complete, network online, etc.)
// to avoid duplicate requests at startup.
#[cfg(feature = "agent_mode_evals")]
me.refresh_available_models(&ResolvedTeamScope::teamless(), ctx);
```
The onboarding view is created only when not logged in (`root_view.rs:1932-1947`, the
logged-in branch is `AuthOnboardingState::Terminal`), or when `!is_onboarded`
(`root_view.rs:4141-4155`); the placeholder user has `is_onboarded: true`
(`crates/warp_server_auth/src/user.rs:181`, `User::local` spreads `..Self::test()` at `:205`),
or from a debug action refused in release (`root_view.rs:2312-2315`).
`refresh_onboarding_account_state` is reached only from that view's subscriptions
(`root_view.rs:2299`, `:2989`).

The other sources of a model list are `GetUser.llms` (`auth_manager.rs:501-503`, never runs)
and the `featureModelChoice` inside each workspace/team of `GetWorkspacesMetadataForUser`
(B5.2). With neither, `UserWorkspaces::feature_model_choice_for_scope` falls back to
`ModelsByFeature::default()` (`app/src/workspaces/user_workspaces/team_workspace_settings.rs:792-805`),
i.e. one hard-coded entry `id: "auto"`, `display_name: "auto (cost-efficient)"`
(`app/src/ai/llms.rs:733-757`). The workspaceless catalog is memory-only
(`app/src/workspaces/user_workspaces/mod.rs:132`, `:266-268`).
This matches `docs/audit/server-endpoints.md`, where `GetFeatureModelChoices` was not observed.
Experiment to confirm: logstub, open the model picker, grep for `op=GetFeatureModelChoices`.
Consequence: to show the companion server's models, either return one workspace carrying
`featureModelChoice` from `GetWorkspacesMetadataForUser` (B5.2, heavy shape, side effects
UNKNOWN), or add one client line to `start_local_session` calling
`LLMPreferences::refresh_available_models`.

**(3) On a fresh install, execution-profile edits (including "set as default model") are silently dropped until `GetUpdatedCloudObjects` has succeeded once.** See B5.6.

### B5.0b Feature flags in this build

Build features: `release_bundle,gui,nld_classifier_v2,skip_login` plus cargo defaults
(`scripts/build-warp.sh`). Enabled set = cargo-feature-mapped flags in
`app/src/features.rs:22-572` + `RELEASE_FLAGS` − `LOCAL_BUILD_DISABLED_FLAGS`
(`features.rs:568-569`). `bin/oss.rs:27-29` adds `DEBUG_FLAGS` only under `debug_assertions`.
I computed the set with a script (171 flags on). Relevant results:

| Flag | State | Why it matters |
|---|---|---|
| `CloudConversations` | **off** (disabled list, `lib.rs:1166`) | gates all conversation cloud sync |
| `AmbientAgentsRTC`, `CloudMode*`, `CloudAgentRunners`, `WarpManagedSecrets` | off | cloud agents |
| `UsageBasedPricing`, `BillingAndUsagePageV2`, `SoloUserByok`, `ChatGPTSubscription`, `SuperGrok`, `GeminiEnterprise` | off | billing/BYOK |
| `FactoryMcp`, `PreviewUrlsMcp` | off | Warp-hosted MCP |
| `FullSourceCodeEmbedding` | **on** (default cargo feature `remote_codebase_indexing` → `full_source_code_embedding`, `app/Cargo.toml:701`, `:842`) | codebase indexing code is live |
| `CodebaseIndexPersistence`, `CrossRepoContext`, `CodebaseIndexSpeedbump` | off | not in defaults |
| `FileBackedExecutionProfiles`, `SettingsFile`, `MultiProfile` | on | profiles live in settings, not Drive |
| `AgentView`, `AgentManagementView`, `InteractiveConversationManagementView`, `AgentViewConversationListView` | on | conversation list UI exists |
| `APIKeyManagement` | on, but page removed by `SettingsSection::is_available` (`app/src/settings_view/mod.rs:344-355`) | no `ApiKeys` query |
| `AgentHarness`, `ListSkills`, `AIRules`, `SuggestedRules`, `McpServer`, `McpOauth`, `FileBasedMcp` | on | |

Server experiments cannot flip flags in WT (`app/src/server/experiments/mod.rs:68-72`,
uncommitted). At HEAD that guard is absent, but experiments arrive only via `GetUser` or
`GetWorkspacesMetadataForUser.experiments`.

### B5.0c General failure semantics (apply to every op below)

- Non-200 → `GraphQLError::HttpError { status, body }` (`crates/graphql/src/client.rs:197-202`),
  returned as `Err` to the caller. 404 is "actionable" for error reporting
  (`client.rs:69-71`); crash reporting is off, so `report_error!` is a log line.
- 200 with `errors` → logged, then `data` is used if present; if `data` is null the call fails
  with `missing response data for <op>` (`crates/warp_server_client/src/graphql_helpers.rs:150-194`).
- **Never** put the text `User not in context: Not found` in a GraphQL error: it emits
  `AuthEvent::UserAccountDisabled` (`graphql_helpers.rs:157-166`).
- 401/403 are classified as auth rejection (`graphql_helpers.rs:38-40`, `:131-145`). Do not use them.
- Inline-fragment enums: always send `__typename`. A typename the client does not list
  decodes to the `#[cynic(fallback)]` variant. **UNKNOWN** whether a missing `__typename`
  decodes to the fallback or fails; test with one curl-fed response, or simply always send it.
- Enum values are SCREAMING_SNAKE_CASE; fields are camelCase.

---

### B5.1 Summary by user action

| Action | GraphQL sent (other than the already-covered ops) |
|---|---|
| (a) focus agent input / enter agent view | **None.** `AgentViewControllerEvent::EnteredAgentView` handlers are local (`app/src/terminal/view.rs:3239-3300`, `app/src/pane_group/pane/terminal_pane.rs:360-374`, `app/src/ai/active_agent_views_model.rs:177-190`). No `ServerApiProvider` use in `app/src/ai/blocklist/agent_view/` or `app/src/terminal/input/` beyond subscriptions. |
| (b) send a prompt | Before: none. During: `UpdateAgentTask` **only if** the SSE `StreamInit.run_id` is a UUID (B5.3). After: `GetRequestLimitInfo` (covered); `GetWorkspacesMetadataForUser` only if the stream says so (B5.2); `GetAiOveragesForWorkspace` only with a current workspace (B5.4). Thumbs-down: `ProvideNegativeFeedbackResponseForAiConversation` (B5.5). Codebase search tool: B5.7. |
| (c) open model picker | **None** (B5.0 item 2). Selecting a model is local (B5.6). |
| (d) AI settings pages | Warp Agent / Profiles / MCP servers / Knowledge: no GraphQL on open (`on_page_selected` exists only in the files listed in B5.8). Profiles page → `GetRequestLimitInfo` (covered). "Indexing and projects" page and the default **Account** page → `GetWorkspacesMetadataForUser`. |
| (e) conversation list / history | **None.** All cloud conversation ops are behind `CloudConversations` (off) or `AuthComplete` (never emitted). B5.9. |
| (f) edit profile / change model | No direct mutation. Possible deferred `BulkCreateObjects` / `UpdateGenericStringObject` via the sync queue, which is closed until `GetUpdatedCloudObjects` succeeds. B5.6. |
| (g) enter a git repo | **None by default** (`auto_indexing_enabled` default false). Manual indexing → 4-7 ops. B5.7. |

---

### B5.2 `GetWorkspacesMetadataForUser`

- Query file: `crates/graphql/src/api/queries/get_workspaces_metadata_for_user.rs` (root struct `:294-299`).
- Wrapper: `TeamClient::workspaces_metadata`, `app/src/server/server_api/team.rs:152-179`.
- Sender: `TeamUpdateManager` (`app/src/workspaces/update_manager.rs`).

**Triggers reachable in this build**

| # | Call site | Trigger | HEAD | WT |
|---|---|---|---|---|
| 1 | `update_manager.rs:108-119` → `poll_for_workspace_metadata_changes` `:276-327` | `TeamTesterStatusEvent::InitiateDataPollers` | no | **yes, at startup; repeats every `PERIODIC_POLL` = 10 min ±20 %** (`app/src/server/retry_strategies.rs:19`) |
| 2 | `update_manager.rs:91-106` | `NetworkStatus` goes Offline→Online (B5.11) | **yes** | yes |
| 3 | `app/src/ai/blocklist/controller.rs:4681-4685` | SSE `StreamFinished.should_refresh_model_config == true` (**server-controlled**) | yes | yes |
| 4 | `controller.rs:4196-4206` | stream error `AIApiError::QuotaLimit` | yes | yes |
| 5 | `app/src/settings_view/main_page.rs:1297-1303` | Settings **Account** page selected. `SettingsSection::Account` is `#[default]` (`settings_view/mod.rs:311-313`) and still available | yes | yes |
| 6 | `app/src/settings_view/code_indexing_page.rs:2307-2313` | Settings "Indexing and projects" page selected | yes | yes |
| 7 | `app/src/server/cloud_objects/update_manager.rs:1093-1099` | Drive "team memberships changed" message | needs websocket | needs websocket |
| 8 | `app/src/workspace/view.rs:26666-26670` | `OpenNewWindowForTeam` action | needs a team | needs a team |

Not reachable: `root_view.rs:186`, `:2388`, `:3602` (onboarding/auth flows); `llms.rs:2083`
(ChatGPT); billing/teams pages (removed).

**About `should_refresh_available_llms_on_stream_finish`:** it is dead. It is declared
(`controller.rs:363`), initialised `false` (`:804`), read and reset (`:4421-4422`), and never
assigned `true` anywhere (repo-wide grep). The live equivalent is trigger 3.

Gating: all paths require `AuthState::is_logged_in()` (`update_manager.rs:168`, `:192-195`,
`:284-287`); the poll also needs `NetworkStatus::is_online()` (`:149`). No workspace needed.

**Failure behaviour**
- Poll: `spawn_with_retry_on_error` with `PERIODIC_POLL_RETRY_STRATEGY` = 3 retries,
  2 s ×2 (`retry_strategies.rs:23-28`), so 4 requests per cycle on 404, then waits 10 min.
  Logs at **info**: `"get_workspaces_metadata_for_user: request failed with error {err:#}. Trying again."`
  / `"... Retries exhausted."` (`update_manager.rs:532-543`).
- Out-of-band (triggers 3-8): `with_retry` retries **every** error (`|_| true`, `:201`),
  3 retries at 100 ms ×5 (`retry_strategies.rs:33-38`) → 4 requests; logs **warn**
  `"Workspace metadata: transient error on attempt N, retrying: ..."` (`retry_strategies.rs:223-230`).
- No toast, no banner, does not block AI. Letting it 404 is functionally safe, but noisy
  (8 requests per 10 min in WT).

**Minimal neutral response** (verified against structs at
`get_workspaces_metadata_for_user.rs:232-299` and `crates/graphql/src/api/ai.rs:20-49`)
```json
{"data":{
  "user":{"__typename":"UserOutput","user":{
    "profile":{"uid":"local"},
    "aiCreditAvailability":{"available":true,"denialReason":"NONE","creditSource":null},
    "billingMetadata":null,
    "workspaces":[],
    "experiments":null,
    "discoverableTeams":[]}},
  "pricingInfo":{"__typename":"PricingInfoUnavailable"}
}}
```
`pricingInfo` is non-optional, so it must be an object; an unlisted typename gives
`PricingInfoResult::Unknown` → `None` (`team.rs:167-172`).
`denialReason` values: `schema.graphql:100-108`; `creditSource`: `:110-116`.

**What the client does with it** (`update_manager.rs:547-596`)
- `aiCreditAvailability` is applied directly:
  `usage_model.apply_server_availability(Ok(availability), ctx)` (`:558-562`). From then on
  it is authoritative: `PromptAlertView::determine_state` returns
  `state_from_server_availability` before any local quota logic
  (`app/src/ai/blocklist/prompt/prompt_alert.rs:285-289`), and `available: true` → `NoAlert`
  (`:315-317`). **This is the simplest way to guarantee AI is never quota-gated.**
- `UserWorkspaces::update_workspaces(vec![])` (`user_workspaces/mod.rs:787-800`) → always emits
  `TeamsChanged` and `CodebaseContextEnablementChanged` (`:853-854`).
- Empty `workspaces` is fine: the code only sets a current workspace
  `if let Some(workspace_uid) = workspaces.first()` (`update_manager.rs:572-582`), so
  `current_workspace()` stays `None`. A workspace whose `uid` is `"NOT_A_REAL_WORKSPACE_UID"`
  is filtered out too (`app/src/workspaces/gql_convert.rs:93`, `:1500-1508`).
- `experiments: null` → skipped (`update_manager.rs:584-588`).
- Side effects of every **successful** response, via `TeamsChanged`:
  - `ApiKeyManager` refreshes AWS credentials (`app/src/ai/aws_credentials.rs:246-257`),
    which with no Bedrock team calls `set_aws_credentials_state(Disabled)` (`:293-296`), which
    **always** emits `KeysUpdated` (`crates/ai/src/api_keys.rs:1088-1095`) → **`GetAICreditAvailability`** (B5.4).
  - `HarnessAvailabilityModel` re-fetches → `GetAvailableHarnesses` (covered)
    (`app/src/ai/harness_availability.rs:153-158`).

**Would answering it populate the model list?** Only if `workspaces` is non-empty.
`featureModelChoice` exists on `Workspace` and `Team` only
(`crates/graphql/src/api/workspace.rs`, structs `Workspace` and `Team`), converted at
`gql_convert.rs:1467-1469` into `Workspace.feature_model_choice`. Lookup order for a
teamless scope is team → current workspace → workspaceless
(`team_workspace_settings.rs:792-805`). With `workspaces: []` the list stays the hard-coded
`auto`.

If you choose to deliver models this way, the smallest `Workspace` that satisfies the cynic
struct (all `Option` fields null; enum spellings checked in `schema.graphql`:
`CustomerType` has `FREE`, `DelinquencyStatus` `NO_DELINQUENCY`, `ChargeUnit` `CREDITS`,
`AdminEnablementSetting`/`UgcCollectionEnablementSetting` `RESPECT_USER_SETTING`,
`LlmProvider` `UNKNOWN`):
```json
{"uid":"local-workspace","name":"Local","stripeCustomerId":null,
 "members":[],"teams":[],"openTeams":[],
 "billingMetadata":{"customerType":"FREE","delinquencyStatus":"NO_DELINQUENCY",
   "tier":{"name":"local","description":"","chargeUnit":"CREDITS",
     "warpAiPolicy":null,"teamSizePolicy":null,"sharedNotebooksPolicy":null,
     "sharedWorkflowsPolicy":null,"sessionSharingPolicy":null,"aiAutonomyPolicy":null,
     "telemetryDataCollectionPolicy":null,"ugcDataCollectionPolicy":null,
     "usageBasedPricingPolicy":null,"codebaseContextPolicy":null,"byoApiKeyPolicy":null,
     "byoEndpointPolicy":null,"managedByokByoePolicy":null,"purchaseAddOnCreditsPolicy":null,
     "enterprisePayAsYouGoPolicy":null,"enterpriseCreditsAutoReloadPolicy":null,
     "multiAdminPolicy":null,"nativeWorkspacesPolicy":null,"ambientAgentsPolicy":null,
     "usageVisibilityPolicy":null},
   "serviceAgreements":[],"aiOverages":null},
 "bonusGrantsInfo":{"grants":[],"spendingInfo":null},
 "billingCycleUsageHistory":null,
 "settings":{"isDiscoverable":false,
   "llmSettings":{"enabled":true,"hostConfigs":[]},
   "teamByo":null,
   "telemetrySettings":{"forceEnabled":false},
   "ugcCollectionSettings":{"setting":"RESPECT_USER_SETTING"},
   "cloudConversationStorageSettings":{"setting":"RESPECT_USER_SETTING"},
   "aiPermissionsSettings":{"allowAiInRemoteSessions":true,"remoteSessionRegexList":[]},
   "linkSharingSettings":{"anyoneWithLinkSharingEnabled":false,"directLinkSharingEnabled":false},
   "secretRedactionSettings":{"enabled":false,"regexes":[]},
   "aiAutonomySettings":{"applyCodeDiffsSetting":null,"readFilesSetting":null,
     "readFilesAllowlist":null,"createPlansSetting":null,"executeCommandsSetting":null,
     "executeCommandsAllowlist":null,"executeCommandsDenylist":null,
     "writeToPtySetting":null,"computerUseSetting":null},
   "usageBasedPricingSettings":{"enabled":false,"maxMonthlySpendCents":null},
   "addonCreditsSettings":{"autoReloadEnabled":false,"maxMonthlySpendCents":null,
     "selectedAutoReloadCreditDenomination":null,"selectedAutoReloadUsageCents":null},
   "codebaseContextSettings":{"enabled":true,"setting":"RESPECT_USER_SETTING"},
   "sandboxedAgentSettings":null,"ambientAgentSettings":null},
 "hasBillingHistory":false,"pendingEmailInvites":[],"isEligibleForDiscovery":false,
 "featureModelChoice":{"agentMode":{...},"planning":{...},"coding":{...},
                       "cliAgent":{...},"computerUseAgent":{...}},
 "totalRequestsUsedSinceLastRefresh":0}
```
Each `{...}` is `AvailableLlms`: `{"defaultId":"<id>","choices":[LlmInfo],"preferredCodexModelId":null}`;
`LlmInfo` here additionally needs `"pricing":{"discountPercentage":null}` and
`"contextWindow":{"isConfigurable":false,"min":N,"max":N,"default":N}` and
`"hostConfigs":[]`, `"provider":"UNKNOWN"`, `"usageMetadata":{"creditMultiplier":null,"requestMultiplier":1}`.

**UNKNOWN (must be tested before relying on it):** behavioural side effects of having a
current workspace. Known ones: `CurrentWorkspaceChanged` → one extra
`GetAICreditAvailability` (`app/src/lib.rs:1962-1973`); `maybe_refresh_ai_overages` becomes
reachable (B5.4); BYO-key gating switches from the `unwrap_or` defaults to
`workspace.billing_metadata` (`user_workspaces/billing_workspace_settings.rs:169-195`);
the list is overwritten on every poll (`update_workspaces` replaces the vector), so it must be
returned consistently every time. Team/tier-derived UI was not audited. Experiment: serve
this body, then check the model picker, Settings > Warp Agent, and the Drive panel for new
team/billing affordances.

### B5.3 `UpdateAgentTask` (the only mutation on the prompt path)

- Mutation file: `crates/graphql/src/api/mutations/update_agent_task.rs:55-64`.
- Wrapper: `ai.rs:3151-3186`. Sender in the GUI: `LocalAgentTaskSyncModel::send_update`,
  `app/src/ai/blocklist/local_agent_task_sync_model.rs:455-509`; singleton registered
  unconditionally (`app/src/lib.rs:2454-2456`).
- Trigger: `BlocklistAIHistoryEvent::UpdatedConversationStatus` / `ConversationServerTokenAssigned`
  (`local_agent_task_sync_model.rs:268-302`), i.e. several times per prompt (in-progress,
  success/error/cancelled).
- **Gate: the conversation must have a `task_id`** (`:551`, `let task_id = conversation.task_id()?;`).
  For a local conversation it comes only from the stream:
  `app/src/ai/agent/conversation.rs:2422-2425`
  ```rust
  self.server_conversation_token = Some(ServerConversationToken::new(init_event.conversation_id));
  let run_id = Some(init_event.run_id).filter(|s| !s.is_empty());
  self.task_id = run_id.as_deref().and_then(|id| id.parse().ok());
  ```
  `AmbientAgentTaskId` parses only a non-nil UUID (`crates/ai_types/src/ambient_agent.rs:21-27`).
  **So: send `run_id: ""` in `StreamInit` and this mutation never fires.** If the companion
  server sends a UUID, expect one `UpdateAgentTask` per status change.
- One-shot per change, serialised per task (`local_agent_task_sync_model/update_queue.rs`); no timer.
- Failure: **warn** log only, `"LocalAgentTaskSyncModel: failed to update task {task_id} (state=...)"`
  (`:481-487`). Does not block the conversation.
- Neutral response:
  `{"data":{"updateAgentTask":{"__typename":"UpdateAgentTaskOutput","responseContext":{"serverVersion":null}}}}`
- Related, non-GraphQL, **UNKNOWN**: with a UUID `run_id` the `OrchestrationEventStreamer`
  may also open `GET {rtc_http_url}/api/v1/agent/events/stream`
  (`app/src/server/server_api.rs:674-704`; `ensure_self_run_id_watched` at
  `app/src/ai/blocklist/orchestration_event_streamer.rs:1083`). Not traced. Experiment: logstub
  with a UUID `run_id`.

`CreateAgentTask` / `CreateLocalAgentTask` are not sent for a normal prompt. `CreateAgentTask`
is called from `app/src/ai/blocklist/child_agent_launch.rs:51` and
`app/src/pane_group/pane/local_harness_launch.rs:257`, i.e. only when the stream asks the
client to start a child agent (start_agent / run_agents tool calls). Do not emit those tool
calls and it stays silent. `GetRunners` (`run_agents_card_view.rs:1110`,
`orchestration_config_block.rs:757`, `conversation_details_panel.rs:843`) is on the same
orchestration path.

### B5.4 `GetAICreditAvailability` triggers (question 1) and `GetAiOveragesForWorkspace`

`AIRequestUsageModel::request_availability_refresh` (`app/src/ai/request_usage_model.rs:411-429`)
requires `is_logged_in()` and de-duplicates with `refresh_in_flight`. One-shot per trigger, no
retry, no timer. Failure: **warn** `"Failed to refresh AI credit availability: {e:#}"` and the
last good value is kept (`:404-407`); nothing user-visible; with no value ever fetched the
client uses the local fallback (`prompt_alert.rs:291-305`).

Callers:
1. `app/src/lib.rs:1962-1973` on `UserWorkspacesEvent::{CurrentWorkspaceChanged, AiOveragesUpdated, PurchaseAddonCreditsSuccess}`.
   With no workspaces none of these is ever emitted (`CurrentWorkspaceChanged` only from
   `set_current_workspace_uid`, `user_workspaces/mod.rs:654-667`).
2. `app/src/lib.rs:1974-1983` on `ApiKeyManagerEvent::KeysUpdated`. **This one does fire:**
   - after every successful `GetWorkspacesMetadataForUser` (chain in B5.2), so in WT roughly
     once per 10-minute poll once that query is answered, and at HEAD after any trigger of B5.2;
   - when the user adds/edits/removes a custom inference endpoint or provider key
     (`crates/ai/src/api_keys.rs:727`, `:775`, `:822`, `:977`, `:1021`, `:1060`, `:1072`, `:1084`);
   - when AWS Bedrock settings change (`aws_credentials.rs:260-270`);
   - at startup if `agents`/custom-endpoint settings are explicitly set in the settings file,
     or (WT) once the cloud-preferences initial load completes
     (`app/src/ai/custom_endpoints.rs:57-64`, `:75-94`). On a fresh profile it does not fire
     at startup (`:88-90` returns early), consistent with the audit.
3. `app/src/root_view.rs:180` (`refresh_onboarding_account_state`): unreachable (B5.0 item 2).

So the answer to "would it ever fire given no UserWorkspaces events" is: **yes, through
`KeysUpdated`**, and as soon as the server answers `GetWorkspacesMetadataForUser` successfully
it fires after each such response. Note the same decision is already embedded in that
response's `aiCreditAvailability`.

`GetAiOveragesForWorkspace`
(`crates/graphql/src/api/queries/get_ai_overages_for_workspace.rs`, wrapper
`app/src/server/server_api/workspace.rs:188-212`): called from
`BlocklistAIController::maybe_refresh_ai_overages` after each stream
(`controller.rs:4435`, `:4461-4488`). First statement:
`let Some(workspace) = workspace else { return; };` (`:4462-4465`), then requires
`workspace.are_overages_enabled() && !has_base_plan_requests_remaining`. **Never sent
without a workspace.** Failure: warn `"Failed to refresh AI overages for workspace: {e:?}"`
(`user_workspaces/mod.rs:1450-1452`). Let it 404.

### B5.5 `ProvideNegativeFeedbackResponseForAiConversation`

- File: `crates/graphql/src/api/mutations/request_bonus.rs` (root struct of that name).
- Wrapper `ai.rs:3022-3052`; caller `request_usage_model.rs:438-520`, from the thumbs-down
  action `app/src/ai/blocklist/block.rs:6931-6953`.
- Gates: the conversation has a server conversation token (`request_usage_model.rs:445-451`)
  and at least one exchange has a server output id (`:489-492`). No flag.
- One-shot. Failure: `report_error!` only (`:513-515`); the "Thank you for the feedback!"
  toast is shown regardless (`block.rs:6956-6959`).
- Neutral: `{"data":{"provideNegativeFeedbackResponseForAiConversation":{"__typename":"RequestsRefundedOutput","requestsRefunded":0,"responseContext":{"serverVersion":null}}}}`
  (`requestsRefunded > 0` would emit a "refunded" event, `:503-510`). Or let it 404.

### B5.6 Execution profiles and model selection (item f)

Storage backend: `FileBackedExecutionProfiles` is on, GUI launch → 
`ProfileSource::SettingsCollection { migrates_legacy_cloud_profiles: true }`
(`app/src/ai/execution_profiles/profiles.rs:72-110`). Profiles are the `AISettings`
setting `execution_profiles` (`app/src/settings/ai.rs:1516-1526`,
`toml_path: "agents.execution_profiles"`, `sync_to_cloud: SyncToCloud::Globally(RespectUserSyncSetting::Yes)`).
They are **not** per-profile Drive objects in this build; the legacy
`UpdateManager::create_ai_execution_profile` / `update_ai_execution_profile` branches
(`profiles.rs:2064-2068`, `:2117-2120`) are not reached once settings are authoritative.

Model picker: `Input::handle_inline_model_selector_event` (`app/src/terminal/input.rs:5425-5466`)
calls `LLMPreferences::update_preferred_agent_mode_llm` (per-terminal, in memory + local
snapshot) and, only with "set as default", `AIExecutionProfilesModel::set_base_model`. No
server call either way.

**Edits can be silently dropped.** On a fresh install `execution_profiles` is not explicitly
set, so the model starts in `SettingsMigrationState::PendingLegacyImport`
(`profiles.rs:170-179`). Every edit then goes through
`activate_pending_settings_collection`:
`profiles.rs:587-595`
```rust
if AuthStateProvider::as_ref(ctx).get().user_id().is_some()
    && !UpdateManager::as_ref(ctx).has_completed_initial_load()
{
    return false;
}
```
`user_id()` is `Some` for the placeholder user (`crates/warp_server_auth/src/auth_state.rs:498-500`),
and `has_initial_load` is set only inside `on_changed_objects_fetched` after a successful
`GetUpdatedCloudObjects` (`app/src/server/cloud_objects/update_manager.rs:1064`). The import
itself (`migrate_settings_profiles`, `profiles.rs:664-787`) has the same precondition
(`:674-676`) and is triggered by `CloudModelEvent::InitialLoadCompleted` /
`CloudPreferencesSyncerEvent::InitialLoadCompleted` (`:426-461`).
- **HEAD:** the query is never sent (unless NetworkManager flips), so profile edits in
  Settings > Profiles and "set as default model" do nothing, with no error.
- **WT:** edits work only after the server has answered `GetUpdatedCloudObjects` with 200
  once in this process.
This is inferred from code, not observed. Experiment: fresh home, change a permission in
Settings > Profiles, reopen settings; compare with logstub (404) and with a stub answering
the query below.

**`GetUpdatedCloudObjects`** (Drive op, but it is the gate above and for every sync mutation)
- File `crates/graphql/src/api/queries/get_updated_cloud_objects.rs`; wrapper
  `app/src/server/server_api/object.rs:703-918`.
- Sent by `UpdateManager::poll_for_updated_objects` (`cloud_objects/update_manager.rs:671-731`),
  started by `InitiateDataPollers` (`:304`, WT) or NetworkStatus Online (`:733-748`, both).
  Every 10 min; 3 retries at 2 s ×2.
- Minimal success:
```json
{"data":{"updatedCloudObjects":{"__typename":"UpdatedCloudObjectsOutput",
  "actionHistories":null,
  "deletedObjectUids":{"folderUids":null,"genericStringObjectUids":null,"notebookUids":null,"workflowUids":null},
  "folders":null,"genericStringObjects":null,"mcpGallery":null,"notebooks":null,
  "responseContext":{"serverVersion":null},"userProfiles":null,"workflows":null}}}
```
- After each success the client also sends **`GetCloudEnvironmentsQuery`**
  (`update_manager.rs:1076`, `:1121-1140`; wrapper `object.rs:1357-1383`). Failure is a
  **warn** only (`"Failed to fetch environment last task run timestamps"`). Let it 404, or
  `{"data":{"getCloudEnvironments":{"__typename":"GetCloudEnvironmentsOutput","cloudEnvironments":[],"responseContext":{"serverVersion":null}}}}`.
- **UNKNOWN:** whether an "everything null" answer makes the client drop local-only Drive
  objects when `forceRefresh` is true. Belongs to the Drive plan; check
  `on_changed_objects_fetched` before shipping.

**Do settings/profile changes produce mutations?** The path is
`SettingsEvent::LocalPreferencesUpdated` → `CloudPreferencesSyncer::handle_local_preference_updated`
→ debounced `maybe_sync_local_prefs_to_cloud`
(`app/src/settings/cloud_preferences_syncer.rs:261-278`, `:379-382`, `:687-782`). It runs
whether or not the user fetch happened. But:
- `settings_sync_enabled` defaults to `false` (`app/src/settings/cloud_preferences.rs:12-16`),
  and `handle_user_fetched` only turns it on for `is_onboarded == Some(false)`
  (`cloud_preferences_syncer.rs:457-465`); the placeholder user is onboarded. With sync off,
  only settings declared `RespectUserSyncSetting::No` are uploaded (`:710-718`).
  `execution_profiles` is `Yes`, so **profile edits are not uploaded by default**.
- Whatever is uploaded goes to `UpdateManager::bulk_create_generic_string_objects` /
  `update_object` → `SyncQueue`. The queue starts closed
  (`app/src/server/sync_queue.rs:372`, `should_dequeue: false`; `dequeue` returns at `:707-709`)
  and is opened only at `cloud_objects/update_manager.rs:1062` after a successful
  `GetUpdatedCloudObjects`. Items persist in SQLite and are reloaded (`app/src/lib.rs:2393`).
- Result: **HEAD sends no cloud-object mutation at all** (absent a NetworkManager flip).
  **WT** sends them once `GetUpdatedCloudObjects` succeeds: `BulkCreateObjects`
  (`object.rs:277`), `CreateGenericStringObject` (`:352`), `UpdateGenericStringObject` (`:588`),
  plus the notebook/workflow/folder equivalents. On that first load `handle_initial_load`
  uploads every always-sync setting with a local value (`cloud_preferences_syncer.rs:650-669`).
  Shapes not derived here (Drive plan). Retry: `RetryOption::exponential(1 s, 2., 3)`
  (`sync_queue.rs:41-42`), warn logs.

The same queue carries rules (`AIFact`), MCP servers and templatable MCP servers created in
Settings > Knowledge / MCP servers (`QueueItem::UpdateAIFact`, `UpdateMCPServer`,
`UpdateTemplatableMCPServer`, `sync_queue.rs:430-440`). Those pages make no direct GraphQL call.

### B5.7 Codebase indexing (item g)

Enabled? `FullSourceCodeEmbedding` is on; `is_codebase_context_enabled` is true by default
(no teams → `AdminEnablementSetting::RespectUserSetting` default, `workspace.rs:927-932`;
setting `codebase_context_enabled` default `true`, `app/src/settings/code.rs:15-25`).
But **automatic** indexing needs `auto_indexing_enabled`, default `false`
(`code.rs:26-36`; checks at `app/src/ai/persisted_workspace.rs:688-695` and
`app/src/ai/codebase_auto_indexing.rs:55-61`). So `cd` into a git repo sends nothing.

Indexing starts when the user asks for it: Settings > "Indexing and projects"
(`code_indexing_page.rs:404`, or toggling auto-indexing `:523`), the `/init` project flow
(`app/src/terminal/view/init_project/mod.rs:1067`), the index banner
(`app/src/terminal/view.rs:11106-11112`, `:28686-28698`). Previously indexed repos are
re-synced at each start (`app/src/lib.rs:2741-2747`, `manager.rs:1129`).

Operations, in order (`crates/ai/src/index/full_source_code_embedding/`, wrappers
`app/src/server/server_api/ai.rs:4538-4711` and `:2946-3020`):

| Op (`?op=`) | File | When |
|---|---|---|
| `CodebaseContextConfigQuery` | `queries/codebase_context_config.rs` | start of every full sync (`sync_client.rs:157-160`); also remote search (`app/src/ai/get_relevant_files/remote_search/native.rs:135`) |
| `SyncMerkleTree` | `queries/sync_merkle_tree.rs` | repeated, top-down, until no changed nodes (`sync_client.rs:105-113`, `:174-183`) |
| `GenerateCodeEmbeddings` | `mutations/generate_code_embeddings.rs` | batches of changed leaves (`sync_client.rs:87-103`) — **uploads file contents** |
| `UpdateMerkleTree` | `mutations/update_merkle_tree.rs` | intermediate nodes (`sync_client.rs:116-124`) |
| `PopulateMerkleTreeCache` | `mutations/populate_merkle_tree_cache.rs` | once after a successful flush (`codebase_index.rs:1090-1101`) |
| `GetRelevantFragmentsQuery` | `queries/get_relevant_fragments.rs` | agent `search_codebase` tool on an indexed repo (`codebase_index.rs:1458`) |
| `RerankFragments` | `queries/rerank_fragments.rs` | after the previous one (`codebase_index.rs:1561`) |

Periodic: incremental sync at the server-supplied `embeddingCadence` seconds
(`codebase_index.rs:865`; default 1 h, `:64`) and a re-index every 20 min (`:63`, `:1236`).

Failure: `SyncOperationResult::Error` → index state `Failed`, shown as a status on the
indexing settings page; **no toast**, AI is not blocked. `search_codebase` reports
`SearchCodebaseFailureReason::CodebaseNotIndexed` / `GetRelevantFilesError` back to the agent
(`app/src/ai/blocklist/action_model/execute/search_codebase.rs:137`, `:240`). The first
request (`CodebaseContextConfigQuery`) failing aborts the sync before anything else is sent.

Recommendation: let all seven 404 unless the companion server implements embeddings.
If you want a clean "no-op" instead of `Failed`:
- `{"data":{"codebaseContextConfig":{"__typename":"CodebaseContextConfigOutput","embeddingCadence":3600,"embeddingConfig":"VOYAGE_3_5_512"}}}`
  (enum values: `crates/graphql/src/api/full_source_code_embedding.rs:6-18`)
- `{"data":{"syncMerkleTree":{"__typename":"SyncMerkleTreeOutput","responseContext":{"serverVersion":null},"changedNodes":[]}}}`
  (empty = "server already has everything", so no uploads follow)
- `{"data":{"populateMerkleTreeCache":{"__typename":"PopulateMerkleTreeCacheOutput","success":true}}}`
- `{"data":{"getRelevantFragments":{"__typename":"GetRelevantFragmentsOutput","candidateHashes":[]}}}`
- `{"data":{"rerankFragments":{"__typename":"RerankFragmentsOutput","rankedFragments":[]}}}`
- `{"data":{"updateMerkleTree":{"__typename":"UpdateMerkleTreeOutput","responseContext":{"serverVersion":null},"results":[]}}}`
- `{"data":{"generateCodeEmbeddings":{"__typename":"GenerateCodeEmbeddingsOutput","responseContext":{"serverVersion":null},"embeddingResults":[]}}}`

Index limits (`max_indices_allowed`, `max_files_per_repo`, batch size) come from
`GetRequestLimitInfo` (`request_usage_model.rs:677-689`).

### B5.8 Settings pages (item d)

`on_page_selected` implementations that do network work:
`main_page.rs:1297` (B5.2), `code_indexing_page.rs:2307` (B5.2),
`agent_profiles_page.rs:1819-1825` (`GetRequestLimitInfo`, covered),
`platform_page.rs:931` (`ApiKeys`), `show_blocks_view.rs:616` (`GetBlocksForUser`),
`referrals_page.rs:411`, billing, teams, environments. The last five sections are removed by
`SettingsSection::is_available` (`settings_view/mod.rs:344-355`: `BillingAndUsage`, `Teams`,
`Referrals`, `SharedBlocks`, `CloudEnvironments`, `WarpCloudAgentAPIKeys`).
**UNKNOWN** whether every construction path honours `is_available` (e.g. a restored
settings pane or `warp://settings/...` deep link); experiment: logstub + open each
remaining sidebar entry.

`warp_agent_page.rs`, `mcp_servers_page.rs`, `knowledge_page.rs`, `cli_agents_page.rs` have
no `on_page_selected` and no direct server call. BYOK section: provider keys are in the local
secure store (`crates/ai/src/api_keys.rs`); the only network effect is `KeysUpdated` →
`GetAICreditAvailability` (B5.4). Managed MCP (`CreateManagedMcpClientConfig(s)`) is used
only by the CLI agent driver (`app/src/ai/agent_sdk/driver/mcp_startup.rs:1163`).
`sync_builtin_servers` is gated by `FactoryMcp` (off) (`app/src/ai/mcp/templatable_manager/native.rs:832-834`).
Skills: `list_skills` is REST and CLI-only (`ai.rs:3502-3512`, caller `agent_sdk/agent_config.rs:258`).

### B5.9 Conversation list / history (item e)

| Op | Call site | Why it is not sent |
|---|---|---|
| `ListAIConversations` (wrapper `get_ai_conversation`, `ai.rs:3333-3376`) | `history_model/conversation_loader.rs:107-123` | `if !FeatureFlag::CloudConversations.is_enabled() { return None; }` (`:112-114`) |
| `ListAIConversationMetadata` (`ai.rs:3378-3419`) | `history_model.rs:2166-2190` (after each stream) | `should_fetch_metadata = FeatureFlag::CloudConversations.is_enabled() && ...` |
| same | `agent_conversations_model.rs:1012`, `:1061` | only from `handle_auth_manager_event` on `AuthComplete` (`:796-809`); `AuthComplete` is emitted only at `auth_manager.rs:613` inside `on_user_fetched` |
| `DeleteAIConversation` | `app/src/ai/conversation_utils.rs:24`, `:80` | `FeatureFlag::CloudConversations` |
| `GetAIConversationFormat` | none | wrapper `ai.rs:3421` has no caller in the repo |

The list panel registers itself (`workspace/view/left_panel.rs:1257`, `workspace/view.rs:9641`)
→ `update_polling_state`, but polling needs `initial_load_state.can_poll()`
(`agent_conversations_model.rs:161-170`, `:1182-1184`), and the state stays
`WaitingForCloud` forever because the cloud load only starts on `AuthComplete`. The poll is
REST anyway (`list_ambient_agent_tasks`, `ai.rs:3242-3253`), and so is not sent either.
Conversations are restored from the local SQLite store.

### B5.10 Adjacent AI operations (not in a-g, same server)

| Op | Trigger | Failure |
|---|---|---|
| `GenerateCommands` (`mutations/generate_commands.rs`) | AI command search (`app/src/search/command_search/warp_ai.rs:199`) | search shows an error row |
| `GenerateDialogue` (`mutations/generate_dialogue.rs`) | legacy Warp AI panel (`app/src/ai_assistant/requests.rs:193`, gated by `is_logged_in` `:134`) | error in panel |
| `GenerateMetadataForCommand` | workflow "autofill" (`app/src/workflows/workflow_view.rs:2598`, `app/src/drive/workflows/ai_assist.rs:97`) | error state in editor |
| `GetUserSettings` / `UpdateUserSettings` | privacy settings; fetch only in `on_user_fetched` (`auth_manager.rs:551`), update on privacy toggles (`app/src/settings/privacy.rs:690`) | log |
| `GetCloudObject` | opening/refreshing a single Drive object (`cloud_objects/update_manager.rs:1482`, `:1612`) | Drive plan |

Whether the UI entry points of the first three are still visible in this build is
**UNKNOWN** (not traced); shapes are in the listed files.

### B5.11 Network status (question 3)

`NetworkStatus` (`app/src/network.rs`) starts `Online` (`:33-36`) and changes only through
`reachability_changed`, called from the platform callback
(`app/src/lib.rs:2838-2841`) and a debug toggle. **It never probes a server endpoint.**
On Linux it listens to NetworkManager over the system D-Bus:
`crates/warpui/src/windowing/winit/linux/zbus/network_status.rs:40-50`
```rust
// Only consider the internet as connected if it is equivalent to
// `NM_STATE_CONNECTED_GLOBAL`, ...
if args.state == 70 {
    let _ = event_proxy.send_event(CustomEvent::InternetConnected);
} else {
    let _ = event_proxy.send_event(CustomEvent::InternetDisconnected);
}
```
(macOS: `SCNetworkReachability` for host `0.0.0.0`, `crates/warpui/src/platform/mac/objc/app.m:425`.)
Only `StateChanged` signals count; with no NetworkManager the watcher logs a warning and the
app stays `Online`.

Consequences:
- If NetworkManager reports anything but 70 (LAN without internet = 60 `CONNECTED_SITE`,
  50 `CONNECTED_LOCAL`, captive portal), the app is "offline" even though a LAN or localhost
  companion server is reachable: `PromptAlertState::NoConnection` (`prompt_alert.rs:257-259`)
  **blocks AI requests** (`:535-548`), next-command suggestions stop
  (`app/src/terminal/input.rs:7348`), pollers and the sync queue stop
  (`cloud_objects/update_manager.rs:743-746`).
- Each Offline→Online transition starts the workspace-metadata poll and the cloud-object
  poll **even at HEAD** (`workspaces/update_manager.rs:97-102`, `cloud_objects/update_manager.rs:739-741`),
  and refreshes harnesses (`harness_availability.rs:138-145`). So "pollers never start" at
  HEAD holds only until the first network flap.

### B5.12 `GetUser` (question 4)

Confirmed never sent. `fetch_user` has seven call sites, all in `auth_manager.rs`:
`initialize_user_from_auth_payload` (`:251`), `resume_interrupted_auth_payload` (`:278`),
`initialize_user_from_session_cookie` (`:294`, wasm), `refresh_user` (`:320`),
`authenticate_api_key` (`:365`, needs an API key at startup), device-code flow (`:423`),
anonymous-user creation (`:741`). The only one reached is `refresh_user`, and
`Credentials::Test.login_token()` is `None` (`crates/warp_server_auth/src/credentials.rs:126-127`),
so it returns before `fetch_user` (HEAD: logs "Attempted to refresh a user with no login
token, skipping"; WT: `start_local_session`). The login/anonymous flows need the auth UI,
which is not shown because `is_logged_in()` is true at start (`root_view.rs:1932-1933`).

Skipped parts of `on_user_fetched` (`auth_manager.rs:441-613`) that matter for AI:

| Skipped | Line | Effect | WT |
|---|---|---|---|
| `handle_experiments_fetched(server_experiments)` | 467-469 | no server experiments; flags stay at build values | still skipped |
| `SettingsInitializer::handle_user_fetched` | 471-473 | no-op for an onboarded user | called |
| `TeamTesterStatus::initiate_data_pollers(false)` | 489-491 | no workspace or Drive polling | **called** |
| `CloudPreferencesSyncer::handle_user_fetched` | 493-495 | settings sync never initialises; `InitialLoadCompleted` never fires | called (still waits for `GetUpdatedCloudObjects`) |
| `refresh_request_usage_async` | 497-499 | (startup refresh happens elsewhere, per the audit) | called |
| `LLMPreferences::update_feature_model_choices(Ok(llms))` | 501-503 | **no model list** | **still skipped** |
| `PersistedWorkspace::on_user_changed` | 505-507 | codebase-index limits not re-applied | still skipped |
| `PrivacySettings::fetch_or_update_settings` | 551 | no `GetUserSettings` | still skipped |
| `ctx.emit(AuthManagerEvent::AuthComplete)` | 613 | no cloud conversation metadata load (`agent_conversations_model.rs:804`), no `HarnessAvailabilityModel` auth refresh (`harness_availability.rs:147-152`), no legacy profile migration trigger (`profiles.rs:419-421`), no built-in MCP sync (`native.rs:399`) | **still skipped** |

### B5.13 Recommended server answers

| Op | Recommendation |
|---|---|
| `GetWorkspacesMetadataForUser` | Answer with the B5.2 body. Stops retry noise, pins `aiCreditAvailability.available = true`. |
| `GetAICreditAvailability` | Answer (shape already known); it will be requested after every successful metadata response. |
| `GetUpdatedCloudObjects` | **Must answer 200** (B5.6 body at minimum) or profile edits and all Drive sync stay blocked. |
| `GetCloudEnvironmentsQuery` | 404 is fine (warn log). |
| `UpdateAgentTask` | Avoid by sending an empty `run_id`; otherwise answer the one-line body. |
| `ProvideNegativeFeedbackResponseForAiConversation` | 404 is fine, or `requestsRefunded: 0`. |
| `GetAiOveragesForWorkspace` | 404; unreachable without a workspace. |
| Codebase ops (7) | 404, or the no-op bodies in B5.7. |
| `ListAIConversations`, `ListAIConversationMetadata`, `DeleteAIConversation`, `GetAIConversationFormat`, `CreateAgentTask`, `GetRunners`, `ApiKeys`, `GetUser` | Not sent; 404. |

### B5.14 UNKNOWN list

1. Missing `__typename` on inline-fragment results: fallback or decode error? (always send it).
2. Side effects of returning a non-empty `workspaces` list (B5.2).
3. Whether an all-null `GetUpdatedCloudObjects` answer deletes local-only Drive objects.
4. Whether a UUID `run_id` opens the agent-events SSE stream (B5.3).
5. Whether removed settings sections can still be reached by deep link or session restore (B5.8).
6. Whether the legacy `GenerateCommands` / `GenerateDialogue` / `GenerateMetadataForCommand` entry points are visible.
7. The profile-edit drop (B5.6) and the "no `GetFeatureModelChoices`" finding (B5.0) are code-derived, not observed; both have one-step logstub experiments.
8. Whether the workspace `feature_model_choice` survives a restart from SQLite (comments at `user_workspaces/mod.rs:248-260` suggest yes, `:628-632` suggest only names/IDs are cached).


---

## D. Helper endpoints

All paths are relative to `/home/user/Tmp/warp-local/upstream`. Source reading only; nothing was built or run.
"This build" = `packaging/warp-local/PKGBUILD:68` `_features='release_bundle,gui,nld_classifier_v2,skip_login'` on top of the default cargo feature list, binary `warp-oss` (`app/src/bin/oss.rs`).

Contents: D.0 shared facts, D.1 `/ai/generate_input_suggestions`, D.2 `/ai/generate_am_query_suggestions`, D.3 endpoint inventory, D.4 `/ai/generate_block_title` and `/ai/predict_am_queries` detail, D.5 UNKNOWNs, D.6 surprises.

---

### D.0 Facts shared by both JSON helpers

**HTTP client / headers**

- Both use `self.base_client.http_client().post(url)` then `.json(request)` (`app/src/server/server_api.rs:1176-1191`, `1248-1260`). `.json` wraps `reqwest::RequestBuilder::json` (`crates/http_client/src/lib.rs:501-515`), so the body is compact JSON and reqwest sets `Content-Type: application/json`.
- Authorization: `get_or_refresh_access_token()` then `if let Some(token) = auth_token.as_bearer_token() { request_builder.bearer_auth(token) }` (`server_api.rs:1174`, `1183-1187`; `1234`, `1249-1251`). In the login-free build the token comes from `crates/warp_server_client/src/auth/session.rs:248-253`:
  ```rust
  #[cfg(feature = "skip_login")]
  if matches!(self.auth_state.credentials(), Some(Credentials::Test)) {
      return Ok(local_auth_token(current_local_token()));
  }
  ```
  and `crates/warp_server_auth/src/local_token.rs:33-38` returns `AuthToken::Bearer(token)` if a non-empty token is configured, otherwise `AuthToken::NoAuth` (no `Authorization` header at all). So: `Authorization: Bearer <WARP_LOCAL_TOKEN>` if set, else header absent.
- Team scope header: `if let Some(team_uid) = team_scope.team_uid() { request_builder.header(TEAM_UID_HEADER, team_uid.uid()) }` (`server_api.rs:1180-1182`, `1252-1254`); `pub const TEAM_UID_HEADER: &str = "X-Warp-Team-Uid";` (`crates/warp_server_client/src/base_client.rs:38`). Only present when the window has a team context.
- Automatic Warp headers added by the client to every request (`crates/http_client/src/lib.rs:319-398`, native builds always include them, `:314-317`): `X-Warp-Client-ID` (`lib.rs:48`, only if a client id exists), `X-Warp-Client-Version` (`lib.rs:31`, only `if let Some(app_version) = ChannelState::app_version()`), `X-Warp-OS-Category`, `X-Warp-OS-Name`, `X-Warp-OS-Version` (`lib.rs:34-41`), a Linux kernel version header, and a trace-link header only when an OTEL span context exists (names of the last two are in `mod headers`, `lib.rs:29-50`, not quoted). A stub can ignore them all.
- No ambient-agent headers on these two (those are only added in `crates/warp_multi_agent_client/src/lib.rs:81-87`).

**Timeout**

- None per request: neither function calls `.timeout(...)`. The shared client sets only HTTP/2 keep-alive (`crates/http_client/src/lib.rs:149-155`: `http2_keep_alive_interval(Duration::from_secs(60))`, `http2_keep_alive_timeout(Duration::from_secs(15))`). A stub that never answers will hang the request until the caller aborts it (see triggers: both callers abort the in-flight future on the next block/command).

**Response reading (identical for both)**

```rust
.json(request)
.send()
.await?
.error_for_status_with_body()
.await?
.json()
.await?;
```
(`server_api.rs:1188-1194`, `1255-1261`.) `error_for_status_with_body` (`crates/http_client/src/lib.rs:764-777`) returns `ResponseError { source, headers, body }` for any non-2xx (it uses reqwest's `error_for_status_ref`, i.e. 4xx and 5xx), reading the body text for the error.

**Error mapping into `AIApiError`** (`server_api.rs:158-203` enum, `205-279` conversions)

- Non-2xx:
  ```rust
  if err.status() == Some(http::StatusCode::TOO_MANY_REQUESTS) {
      return Self::error_for_429(headers, body);
  }
  Self::from_transport_error(err)
  ```
  (`server_api.rs:233-238`). So every non-429 status error (401, 403, 404, 500 ...) becomes `AIApiError::Transport(reqwest_status_error)` via `from_transport_error` (`:241-266`: not timeout, not decode, falls to the final `AIApiError::Transport(err)`). There is no special handling of 401/403. `AIApiError::ErrorStatus` is NOT used on this path (it is only produced for event-stream errors, `:297-302`).
- 429: `error_for_429` (`:269-283`): if response header `X-Warp-Error-Code` (`:83`) equals `OUT_OF_CREDITS` (`:88`) it is `AIApiError::QuotaLimit { user_display_message }` with the message read from body JSON key `userDisplayMessage` (`:153-157`); otherwise `AIApiError::ServerOverloaded`.
- 2xx with undecodable body: `reqwest::Error` with `is_decode()` true, which becomes `AIApiError::Deserialization(DeserializationError::Transport(err))` (`:249-263`), unless the underlying cause is a `hyper::Error` (then `Transport`).
- Token failure: `get_or_refresh_access_token().await?` converts through `#[error(transparent)] Other(#[from] anyhow::Error)` (`:179-180`).
- No retry, backoff or circuit breaker exists in either function or either caller (see D.1.4 / D.2.4).

**Common gates** (apply to both callers through `AISettings`)

- `is_active_ai_enabled` (`app/src/settings/ai.rs:2354-2358`):
  ```rust
  self.is_any_ai_enabled(app)
      && *self.is_active_ai_enabled_internal
      && AppExecutionMode::as_ref(app).allows_active_ai()
  ```
- `is_any_ai_enabled` (`app/src/settings/ai.rs:2277-2288`):
  ```rust
  *self.is_any_ai_enabled
      // Without a server to talk to, every AI feature would only fail.
      && warp_core::channel::ChannelState::is_server_configured()
      && !is_anonymous_or_logged_out
      && !self.is_ai_disabled_due_to_remote_session_org_policy(app)
  ```
  `is_server_configured` is `CHANNEL_STATE.lock().server_configured` (`crates/warp_core/src/channel/state.rs:186-194`), i.e. true only once the user supplied a server address. `is_anonymous_or_logged_out` = `!self.is_logged_in() || self.is_user_anonymous().unwrap_or(true)` (`crates/warp_server_auth/src/auth_state.rs:370-372`); the login-free build installs `User::local(..)` built on `..Self::test()` (`crates/warp_server_auth/src/user.rs:194-207`, `auth_state.rs:119-131`, `192-199`). Whether `User::test()` is non-anonymous was not opened; see UNKNOWN U1.
- Settings defaults are all `true`: `is_any_ai_enabled` (`ai.rs:1225-1227`), `is_active_ai_enabled_internal` (`ai.rs:1237-1239`), `intelligent_autosuggestions_enabled_internal` (`ai.rs:1286-1288`, toml `agents.warp_agent.active_ai.intelligent_autosuggestions_enabled`), `prompt_suggestions_enabled_internal` (`ai.rs:1301-1303`, toml `agents.warp_agent.active_ai.agent_mode_query_suggestions_enabled`).
- There is no `has_any_ai_remaining`-style quota check on either path (none appears in `next_command_model.rs` or `passive_suggestions/legacy.rs`).
- `NetworkStatus::as_ref(ctx).is_online()` must be true for both (`app/src/network.rs:45-47`).

---

### D.1 `POST /ai/generate_input_suggestions` (Next Command / intelligent autosuggestion)

#### D.1.1 Method, URL, headers, timeout

- `POST {server_root}/ai/generate_input_suggestions`, `server_api.rs:1176-1179`:
  ```rust
  let mut request_builder = self.base_client.http_client().post(format!(
      "{}/ai/generate_input_suggestions",
      ChannelState::server_root_url()
  ));
  ```
  No trailing-slash normalisation here: the URL is the raw `server_root_url()` string followed by the path.
- Headers, timeout: see D.0. No per-request timeout.
- Function signature (`server_api.rs:1168-1173`): `pub async fn generate_ai_input_suggestions(&self, request: &GenerateAIInputSuggestionsRequest, team_scope: RequestTeamScope) -> Result<generate_ai_input_suggestions::GenerateAIInputSuggestionsResponseV2, AIApiError>`.

#### D.1.2 Request JSON

`app/src/ai/predict/generate_ai_input_suggestions/api/request.rs:14-46` (no `rename_all`; keys are the Rust field names):

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenerateAIInputSuggestionsRequest {
    pub context_messages: Vec<String>,
    pub history_context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_context: Option<String>,
    pub rejected_suggestions: Vec<String>,
    pub prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_context: Option<Box<BlockContext>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_result: Option<IntelligentAutosuggestionResult>,
}
```

Note `prefix` has no `skip_serializing_if`, so it is always present and is `null` for the zero-state request.

Nested `IntelligentAutosuggestionResult` (`app/src/terminal/input.rs:1957-1964`):
```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntelligentAutosuggestionResult {
    #[serde(rename = "was_autosuggestion_accepted")]
    pub was_suggestion_accepted: bool,
    #[serde(rename = "was_autosuggestion_from_ai")]
    pub is_from_ai: bool,
    pub predicted_command: String,
}
```

Nested `BlockContext` (`app/src/ai/block_context.rs:12-60`; none of the Option fields has `skip_serializing_if`, so they serialise as `null` when absent):
```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockContext {
    #[serde(rename = "block_id")]
    pub id: BlockId,
    pub index: BlockIndex,
    pub command: String,
    pub output: String,
    pub exit_code: ExitCode,
    #[serde(default)]
    pub is_auto_attached: bool,
    #[serde(default)]
    pub started_ts: Option<DateTime<Local>>,
    #[serde(default)]
    pub finished_ts: Option<DateTime<Local>>,
    #[serde(default)]
    pub pwd: Option<String>,
    #[serde(default)]
    pub shell: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub session_id: Option<u64>,
}
```
The serde encodings of `BlockId`, `BlockIndex` (`warp_terminal::model`) and `ExitCode` (`warp_core::command`) were not opened: UNKNOWN U2.

How the fields are filled (`app/src/ai/predict/generate_ai_input_suggestions.rs:192-209`):
```rust
GenerateAIInputSuggestionsRequest {
    context_messages: convert_context_messages_to_strings(next_command_context.context_messages),
    system_context: next_command_context.ai_execution_context.to_json_string(),
    history_context: merge_history_contexts_to_string(next_command_context.history_contexts),
    rejected_suggestions: vec![],
    prefix,
    block_context,
    previous_result,
}
```
- `context_messages`: each element is a JSON **string** (double-encoded) of `ContextMessageInput { input, output, context: CommandContext { pwd, git_branch, exit_code } }` (`generate_ai_input_suggestions.rs:18-31`, `161-168`). Up to the last 5 finished user blocks, 100 top / 200 bottom lines each: `get_context_messages(terminal_model.clone(), 5, 100, 200)` (`next_command_model.rs:274`).
- `history_context`: newline-joined JSON lines of `CommandWithContext { command, pwd, exit_code, git_branch, start_ts }`, with `...` lines between non-overlapping snippets (`generate_ai_input_suggestions.rs:52-59`, `173-190`); `""` when there is no history.
- `system_context`: `WarpAiExecutionContext::to_json_string()`, an opaque JSON string; inner shape not examined (U3).
- `rejected_suggestions`: always `[]` (`:204`; cycling is a no-op, `next_command_model.rs:261-263`).
- `block_context`: `Some(BlockContext::from_completed_block(..))` for the zero-state call (`app/src/terminal/input.rs:7357-7360`), `None` for prefix calls (`input.rs:10109`).
- `previous_result`: taken from `self.last_intelligent_autosuggestion_result.take()` (`input.rs:7361`), set at command submission from the previous zero-state prediction (`input.rs:8052-8066`).

Example (zero-state; `block_id`/`index`/`exit_code` encodings are illustrative, see U2):
```json
{
  "context_messages": [
    "{\"input\":\"git status\",\"output\":\"On branch main\\n...\",\"context\":{\"pwd\":\"/home/u/proj\",\"git_branch\":\"main\",\"exit_code\":0}}"
  ],
  "history_context": "{\"command\":\"git status\",\"pwd\":\"/home/u/proj\",\"exit_code\":0,\"git_branch\":\"main\",\"start_ts\":\"2026-12-19T10:00:00\"}\n{\"command\":\"git add -A\",\"pwd\":\"/home/u/proj\",\"exit_code\":0,\"git_branch\":\"main\",\"start_ts\":\"2026-12-19T10:00:05\"}",
  "system_context": "{...opaque JSON string...}",
  "rejected_suggestions": [],
  "prefix": null,
  "block_context": {
    "block_id": "<BlockId>", "index": 3, "command": "git status", "output": "On branch main\n...",
    "exit_code": 0, "is_auto_attached": false,
    "started_ts": "2026-12-19T10:00:00+01:00", "finished_ts": "2026-12-19T10:00:00.2+01:00",
    "pwd": "/home/u/proj", "shell": "zsh", "username": "u", "hostname": "host",
    "git_branch": "main", "os": "Linux", "session_id": 1
  },
  "previous_result": {
    "was_autosuggestion_accepted": false,
    "was_autosuggestion_from_ai": true,
    "predicted_command": "git add -A"
  }
}
```

#### D.1.3 Response JSON

`app/src/ai/predict/generate_ai_input_suggestions/api/response.rs:10-22`:
```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentModeSuggestionV2 {
    pub query: String,
    pub context_block_ids: Vec<String>,
}

/// Top-level response type for the `GenerateAIInputSuggestions` API endpoint.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenerateAIInputSuggestionsResponseV2 {
    pub commands: Vec<String>,
    pub ai_queries: Vec<AgentModeSuggestionV2>,
    pub most_likely_action: String,
}
```
- No serde attributes at all: no `#[serde(default)]`, no `deny_unknown_fields`. All three top-level fields are **required** (`Vec`/`String` are not optional for serde derive; the `Default` derive is Rust-side only). Unknown extra fields are ignored.
- Read path: `error_for_status_with_body()` then `.json()` (D.0).
- HTTP 404 with body `{}`: `AIApiError::Transport(status error)`; logged at error level (D.1.4); no UI.
- HTTP 200 with body `{}`: decode failure "missing field `commands`", so `AIApiError::Deserialization(DeserializationError::Transport(..))`; same log line; no UI.
- HTTP 200 with empty body: decode failure (EOF), same as above.

#### D.1.4 Client behaviour on error

Single handler, `app/src/ai/predict/next_command_model.rs:566-614`:
```rust
Err(err) => {
    log::error!("Failed to generate Next Command suggestion: {err:#}");
}
```
(`:610-612`.) That is the entire error path:
- Logged with `log::error!` only (not `report_error!`, so no Sentry path).
- No toast, banner or other UI; `next_command_state` stays `NextCommandSuggestionState::None` (set at `:375`), no `NextCommandSuggestionReady` event is emitted.
- No retry, backoff or circuit breaker; nothing is disabled. The next completed block issues a fresh request. Every failure therefore costs one `ERROR` log line per completed command.
- 429 / quota: mapped to `ServerOverloaded` / `QuotaLimit` (D.0) but handled identically (just the log line).
- State change on error: only `cached_zerostate_next_command_context = Some(..)` for zero-state requests (`:579-581`), which is set on success too.

#### D.1.5 Trigger, frequency, gates

Zero-state path (the only one live in this build):

1. A user block completes; `Input::handle_after_block_completed_event` (`app/src/terminal/input.rs:15931`) runs. For `BlockType::User`, when not a shared-session viewer: `} else if is_next_command_enabled(ctx) { self.maybe_predict_next_action_ai(block_completed, ctx); }` (`input.rs:15985-15987`).
2. `maybe_predict_next_action_ai` (`input.rs:7312-7372`) gates, in order:
   - `if !is_next_command_enabled(ctx) { return; }` (`:7317`), where (`next_command_model.rs:64-67`):
     ```rust
     AISettings::as_ref(app).is_intelligent_autosuggestions_enabled(app)
         && UserWorkspaces::as_ref(app).is_next_command_enabled()
     ```
     `is_intelligent_autosuggestions_enabled` = `self.is_active_ai_enabled(app) && *self.intelligent_autosuggestions_enabled_internal` (`settings/ai.rs:2384-2386`).
     `UserWorkspaces::is_next_command_enabled` (`app/src/workspaces/user_workspaces/billing_workspace_settings.rs:122-132`): `self.current_workspace().is_none_or(|workspace| workspace.billing_metadata.tier.warp_ai_policy.is_some_and(|policy| policy.is_next_command_enabled))`. True with no workspace; with a workspace it requires a non-null `warp_ai_policy` whose `is_next_command_enabled` is true (GraphQL field, `crates/graphql/src/api/billing.rs:178`).
   - command empty or `block_completed.was_part_of_agent_interaction` returns (`:7323-7334`).
   - `editor.active_autosuggestion()` returns (`:7337-7340`).
   - `if !self.buffer_text(ctx).is_empty() { return; }` (`:7343-7345`).
   - `if !NetworkStatus::as_ref(ctx).is_online() { return; }` (`:7349-7351`).
   - `let Some(session) = self.active_session(ctx) else { return; };` (`:7353-7355`).
3. `NextCommandModel::generate_next_command_suggestion_with_prefix(None, ..)` (`next_command_model.rs:349-564`): aborts any in-flight request (`:376`, `255-259`), then in the spawned future:
   - Local history shortcut (needs `local_fs`): if similar history contexts exist and the top candidate passes `is_command_valid`, and `total_history_count >= 2 && likelihood >= 0.25` for zero-state (`(2, 0.25)`, `:431-440`), the client fabricates the response locally and **does not call the server** (`:449-459`).
   - Otherwise: `server_api.generate_ai_input_suggestions(&request, team_scope).await` (`:471-481`).
- No debounce on this path: at most one request per completed non-empty, non-agent user command, with the previous one aborted. The request is also aborted when the user submits a non-empty command (`model.clear_state()`, `input.rs:8014-8016`; `next_command_model.rs:248-253`), so the stub will see client disconnects on slow answers.
- Not gated on agent view / AI input mode at send time; on receipt, if the input is in AI mode the suggestion is discarded and state cleared (`app/src/editor/view/mod.rs:3562-3566`).

Prefix ("partial") path: `generate_autosuggestion_async` (`input.rs:10080-10118`) calls the model with `Some(buffer_text)` only when `FeatureFlag::PartialNextCommandSuggestions.is_enabled() && is_next_command_enabled(ctx)` (`:10095`). That flag is set only by cargo feature `partial_next_command_suggestions` (`app/src/features.rs:131-132`, `app/Cargo.toml:902`), which is not in the default feature list (`app/Cargo.toml:511-726`; only `validate_autosuggestions` of the related names is there, `:542`) and not in `RELEASE_FLAGS` (`crates/warp_features/src/lib.rs:1125-1141`). So in this build it never fires. If it were on, the server call is the last fallback after history and completer (`next_command_model.rs:483-558`), triggered from `maybe_generate_autosuggestion` call sites (`input.rs:7639, 9415, 11077, 11171, 15915, 16009`), with no dedicated debounce in the model.

#### D.1.6 Cheapest valid "nothing to suggest" response

Recommended:
```
HTTP/1.1 200 OK
Content-Type: application/json

{"commands":[],"ai_queries":[],"most_likely_action":""}
```
Why it is clean, traced through the success branch (`next_command_model.rs:583-609`) and the consumer:
- Deserialises (all three required fields present).
- Zero-state (`prefix == null`): no prefix check; stores `ZeroStateSuggestionInfo { predicted_command: "", is_from_ai: true }` (`:596-599`), sets state `Ready`, emits `NextCommandSuggestionReady`.
- Prefix case: `"".starts_with(prefix)` is false for a non-empty prefix, which would hit `log::warn!("Next command suggestion `{}` does not start with prefix `{}`.", ..)` (`:585-594`). Not reachable in this build (prefix path is flag-gated off). If the prefix path is ever enabled, the stub should echo the prefix: `"most_likely_action": <request.prefix>` (then `strip_prefix` yields `""`, see next bullet).
- Consumer `Input::handle_next_command_model_event` (`input.rs:7003-7028`) calls `editor.maybe_populate_intelligent_autosuggestion`, which does `command.strip_prefix(self.buffer_text(ctx).as_str())` and `self.set_autosuggestion(autosuggestion, ..)` (`app/src/editor/view/mod.rs:3567-3591`). With `""` this stores an `AutosuggestionState` whose text is empty; `is_active()` is `current_autosuggestion_text.is_some_and(|text| !text.is_empty())` (`editor/view/mod.rs:1970-1975`), so `active_autosuggestion()` stays false and nothing is drawn as ghost text (rendering of an empty-text state was not traced pixel-level; see U4).
- No log line on this path.
- Side effect: on the next submitted command the request carries `previous_result.predicted_command == ""` with `was_autosuggestion_from_ai: true` (`input.rs:8052-8066`). Harmless for a stub.

Alternative that avoids even creating the empty autosuggestion state: `"most_likely_action":"{}"`. `command_suggestion()` returns `None` when the string starts with `{` (`next_command_model.rs:94-107`: "If AI accidentally returned JSON instead of a plain string for the most likely action, don't use it."), so `set_autosuggestion` is never called. It relies on a guard meant for malformed output and puts `"{}"` into `previous_result.predicted_command`; the empty-string form is the more natural contract, so it is the recommended one. Do not return 204/empty body or `{}`: both are decode errors and produce the `ERROR` log line.

---

### D.2 `POST /ai/generate_am_query_suggestions` (legacy passive "prompt suggestions" banner)

#### D.2.1 Method, URL, headers, timeout

- `POST {server_root}/ai/generate_am_query_suggestions`, `server_api.rs:1236-1248`:
  ```rust
  cfg_if::cfg_if! {
      if #[cfg(feature = "agent_mode_evals")] {
          let url = format!("{}/agent-mode-evals/generate_am_query_suggestions", ChannelState::server_root_url());
      } else {
          let url = format!("{}/ai/generate_am_query_suggestions", ChannelState::server_root_url());
      }
  }
  let mut request_builder = self.base_client.http_client().post(url);
  ```
  (`agent_mode_evals` is not among this build's features, so the `/ai/` form applies.)
- Headers and timeout: as D.0 (bearer if configured, `X-Warp-Team-Uid` if team scope, JSON content type, no timeout).

#### D.2.2 Request JSON

`app/src/ai/predict/generate_am_query_suggestions/api/request.rs:11-25`:
```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenerateAMQuerySuggestionsRequest {
    pub context_messages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_context: Option<String>,
    /// Exit code for the command run.
    pub exit_code: i32,
}
```
Built in `build_prompt_suggestions_request` (`app/src/ai/blocklist/passive_suggestions/legacy.rs:677-716`):
```rust
let json_message = json!({
    "command": processed_input,
    "output": processed_output,
    "exit_code": exit_code,
    "pwd": working_dir,
});
Some(GenerateAMQuerySuggestionsRequest {
    context_messages: vec![json_message.to_string()],
    system_context: execution_context.to_json_string(),
    exit_code: exit_code.value(),
})
```
Exactly one context message (a JSON string) for the just-completed block, truncated to `NUM_TOP_BLOCK_LINES = 100` / `NUM_BOTTOM_BLOCK_LINES = 200` (`legacy.rs:46-47`). The inner `"exit_code"` uses `ExitCode`'s own Serialize (U2); the top-level one is a plain `i32`.

Example:
```json
{
  "context_messages": [
    "{\"command\":\"cargo build\",\"exit_code\":101,\"output\":\"error[E0308]: mismatched types\\n...\",\"pwd\":\"/home/u/proj\"}"
  ],
  "system_context": "{...opaque JSON string...}",
  "exit_code": 101
}
```

#### D.2.3 Response JSON

`app/src/ai/predict/generate_am_query_suggestions/api/response.rs:9-52`:
```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenerateAMQuerySuggestionsResponse {
    pub id: String,
    pub suggestion: Option<Suggestion>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Suggestion {
    Simple(SimpleQuery),
    Coding(CodingQuery),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SimpleQuery {
    pub query: String,
    /// If the query is a complex task, we should use Dispatch to create a plan first.
    pub should_plan_task: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodingQuery {
    pub files: Vec<GeneratedFileLocations>,
    pub query: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeneratedFileLocations {
    pub file_name: String,
    pub line_numbers: Option<Vec<usize>>,
}
```
- `id`: **required** string. `suggestion`: `Option`, so it may be `null` or omitted (serde derive treats a missing `Option` field as `None`). No `#[serde(default)]`, no `deny_unknown_fields`; unknown fields ignored.
- `Suggestion` is serde's default externally tagged enum with lowercase variant names: `{"simple": {"query": "...", "should_plan_task": false}}` or `{"coding": {"files": [{"file_name": "src/x.rs", "line_numbers": [1,2]}], "query": "..."}}`. Inside the variants `query`, `should_plan_task`, `files`, `file_name` are required; `line_numbers` is optional (and discarded, `response.rs:54-63`).
- Read path: `error_for_status_with_body()` then `.json()` (D.0).
- HTTP 404 with body `{}`: `AIApiError::Transport(status error)`; reported via `report_error!` (D.2.4); no UI.
- HTTP 200 with body `{}`: decode error (missing field `id`), so `AIApiError::Deserialization(..)`; reported; no UI.
- HTTP 200 with empty body: decode error (EOF); same.

#### D.2.4 Client behaviour on error

`legacy.rs:310-330`:
```rust
let prompt_suggestion = match result {
    Ok(response) => map_prompt_suggestions_response(response),
    Err(err) => {
        report_error!(
            anyhow::Error::new(err).context("Failed to fetch prompt suggestions")
        );
        AgentModePromptSuggestion::Error
    }
};

ctx.emit(PassiveSuggestionsEvent::PromptSuggestionsGenerated { prompt_suggestion: prompt_suggestion.clone(), block_id: block_id.clone(), command, request_duration_ms });
me.maybe_generate_passive_code_diff(prompt_suggestion, block_id, ctx);
```
- `report_error!` (`crates/warp_errors/src/lib.rs:56-68`):
  ```rust
  let log_level = if err.is_actionable() {
      err.report_error();
      log::Level::Error
  } else {
      log::Level::Warn
  };
  log::log!(target: LOG_TARGET, log_level, "{:#}", err);
  ```
  `report_error()` is Sentry capture only under cargo feature `crash_reporting` (`crates/warp_errors/src/anyhow.rs:26-29`). Actionability for the anyhow chain: false if any cause is registered non-actionable (`anyhow.rs:14-24`). For `AIApiError` (`server_api.rs:353-371`) with `reqwest::Error` rules (`crates/warp_errors/src/reqwest.rs:5-45`), the resulting log level is:
  - 4xx other than 429 (incl. 401/403/404): actionable, so **ERROR**.
  - 5xx: not actionable (`status.is_server_error()`), so **WARN**.
  - connection refused / request / body / decode errors (incl. 200 with `{}` or empty body): not actionable, so **WARN**.
  - 429 (`QuotaLimit` / `ServerOverloaded`): not actionable, so **WARN**.
- UI: none. The event carries `AgentModePromptSuggestion::Error`, and the consumer does nothing for it: `AgentModePromptSuggestion::None | AgentModePromptSuggestion::Error => {}` (`app/src/terminal/view.rs:16596`; dispatch at `view.rs:5886-5899`). `maybe_generate_passive_code_diff` returns unless `Success` (`legacy.rs:398-400`: `let AgentModePromptSuggestion::Success(query) = prompt_suggestion else { return; };`).
- No retry, backoff, circuit breaker or disabling state. One log line per failing completed command.

#### D.2.5 Trigger, frequency, gates

1. `PassiveSuggestionsModel` (legacy) subscribes to terminal model events (`legacy.rs:95-97`); it is always constructed alongside the MAA variant (`app/src/terminal/view.rs:3627`, `3642`).
2. `ModelEvent::AfterBlockCompleted` (`legacy.rs:165-175`):
   ```rust
   if FeatureFlag::PromptSuggestionsViaMAA.is_enabled() {
       self.abort_pending_requests(ctx);
       return;
   }
   let BlockType::User(block_completed) = &after_block_completed_event.block_type else { return; };
   self.handle_user_block_completed(block_completed, ctx);
   ```
   `PromptSuggestionsViaMAA` is set only by cargo feature `prompt_suggestions_via_maa` (`app/src/features.rs:137-138`, `app/Cargo.toml:859`), absent from the default list and from `RELEASE_FLAGS`. So in this build the legacy path (this endpoint) is the live one, and `/ai/passive-suggestions` prompt suggestions (MAA model, gated the other way at `passive_suggestions/maa.rs:384`, `411`) are not.
3. `handle_user_block_completed` (`legacy.rs:219-246`): returns if `block_completed.was_part_of_agent_interaction` (`:224`); aborts pending requests; returns for Oz environment startup commands (flag `CloudModeSetupV2`, disabled in this build via `LOCAL_BUILD_DISABLED_FLAGS`, `crates/warp_features/src/lib.rs:1146`, `:1165`); then:
   ```rust
   if should_generate_unit_test_suggestion(block_completed, &self.terminal_model, ctx) {
       self.generate_unit_test_suggestion(block_completed.clone(), ctx);
   } else if should_generate_prompt_suggestions(block_completed, &self.terminal_model, ctx) {
       self.generate_prompt_suggestions(block_completed.clone(), ctx);
   }
   ```
   - Unit-test branch takes precedence when code suggestions are enabled and toggleable and the command `starts_with("git")`, `contains("commit")` and succeeded (`legacy.rs:621-645`). That branch runs `git show HEAD` locally and then sends a multi-agent request (`controller.send_unit_test_suggestions_request`, `legacy.rs:375`), not this endpoint.
   - `should_generate_prompt_suggestions` (`legacy.rs:597-619`): command non-empty after trim; `NetworkStatus::is_online()`; and
     ```rust
     AISettings::as_ref(ctx).is_prompt_suggestions_enabled(ctx)
         && UserWorkspaces::as_ref(ctx).is_prompt_suggestions_toggleable()
     ```
     `is_prompt_suggestions_enabled` = `self.is_active_ai_enabled(app) && *self.prompt_suggestions_enabled_internal` (`settings/ai.rs:2360-2362`). `is_prompt_suggestions_toggleable` (`billing_workspace_settings.rs:93-103`): no workspace gives true; with a workspace it needs `warp_ai_policy.is_some_and(|policy| policy.is_prompt_suggestions_toggleable)`.
4. `generate_prompt_suggestions` (`legacy.rs:250-332`):
   - Static shortcut: if the command succeeded and matches a built-in rule, a local suggestion is emitted and **no request is sent** (`legacy.rs:272-283`, `655-675`; rules in `passive_suggestions/static_prompt_suggestions.rs:19`).
   - Needs `active_session.ai_execution_environment(ctx)` (`:285-292`) and the block to still exist (`:689-698`, otherwise `report_error!("Failed to fetch prompt suggestions, could not find block with ID", ..)`).
   - Then `server_api.generate_am_query_suggestions(&request, team_scope)` (`:304-308`).
- Frequency: at most one request per completed non-empty, non-agent user command; no debounce. The pending future is aborted on the next `AfterBlockStarted` (`legacy.rs:162-164`), on the next completed block (`:228`), and when a non-passive AI request is sent (`:205-213`). So slow stub responses lead to client-side cancellations.
- Not gated on agent view, on exit code (failed and successful commands both trigger), nor on any quota check.

#### D.2.6 Cheapest valid "nothing to suggest" response

Recommended:
```
HTTP/1.1 200 OK
Content-Type: application/json

{"id":"","suggestion":null}
```
- Deserialises (`id` present; `suggestion` None). `{"id":""}` is equally valid for serde; the explicit `null` is the safest spelling because it does not depend on missing-Option behaviour.
- `map_prompt_suggestions_response` (`legacy.rs:719-754`): `let Some(suggestion) = response.suggestion else { return AgentModePromptSuggestion::None; };`.
- Consumer: `AgentModePromptSuggestion::None | AgentModePromptSuggestion::Error => {}` (`view.rs:16596`): no banner, no telemetry, no log. `maybe_generate_passive_code_diff` returns early (not `Success`), so no follow-up `/ai/multi-agent` code-diff request is triggered.
- No error/warn log line.

Other shapes that also yield no UI but are less clean: a `simple` suggestion with `"query": ""` (maps to `Success` but `if suggestion.prompt.is_empty() { return; }`, `view.rs:16524-16526`); a `coding` suggestion with `"files": []` (falls to `_ => AgentModePromptSuggestion::None`, `legacy.rs:752`). Avoid `{}` (missing `id`: WARN log) and avoid 404 (ERROR log).

---

### D.3 Inventory: other non-GraphQL AI HTTP endpoints

"404 harmless" means: no user-visible error; only a log line or silent.

| Path | Method | Function (file:line) | Trigger | Fires in this build during normal typing? | 404 result |
|---|---|---|---|---|---|
| `/ai/relevant_files` | POST JSON | `ServerApi::get_relevant_files`, `app/src/server/server_api.rs:1198-1224`; caller `app/src/ai/get_relevant_files/controller.rs:316` | Agent "get relevant files" action (codebase file search step inside an agent conversation), when the outline is too large to return whole | No; only inside agent tool execution | Not silent: `report_error!(anyhow!(e).context("get_relevant_files failed"))` then `ctx.emit(GetRelevantFilesControllerEvent::Error { action_id })` (`controller.rs:407-410`), i.e. the agent action fails. Request `{"query": String, "files": [{"path","symbols"}]}`, response `{"relevant_file_paths": [String]}` (`app/src/ai/get_relevant_files/api.rs:3-18`); neutral success `{"relevant_file_paths":[]}` |
| `/ai/predict_am_queries` | POST JSON | `ServerApi::predict_am_queries`, `server_api.rs:1267-1293`; caller `app/src/terminal/input.rs:14386-14475` | Editing a non-empty buffer in AI input mode, debounced 250 ms | No: gated by `FeatureFlag::PredictAMQueries` (cargo feature `predict_am_queries`, not default) | Harmless: `log::warn!("Failed to fetch predicted queries: {err}")` (`input.rs:14452-14454`). Details in D.4 |
| `/ai/transcribe` | POST JSON | `ServerApi::transcribe`, `server_api.rs:1296-1350`; via `app/src/server/voice_transcriber.rs:36`; callers `app/src/editor/view/voice.rs:476`, `app/src/ai/blocklist/agent_view/agent_input_footer/mod.rs:2018`, `crates/warp_tui/src/voice_input.rs:332` | User finishes a voice-input recording (`gui` feature enables `voice_input`, `app/Cargo.toml:751`; gate `is_voice_input_enabled`, `settings/ai.rs:2388-2393`) | Only on explicit voice input | User-visible: non-2xx logs `log::warn!("Non-success status code received: {status}")` and returns `TranscribeError::ErrorStatus` (`server_api.rs:1339-1343`), which shows toast `VOICE_ERROR_TOAST_TEXT` "An error occurred while processing your voice input." (`app/src/editor/view/voice.rs:531-539`, text at `app/src/editor/view/mod.rs:143`); 429 + `X-Warp-Error-Code: OUT_OF_CREDITS` shows the voice-limit toast (`mod.rs:142`). Does not use `error_for_status`; response `{"text": String}` (`app/src/ai/voice/transcribe/api/response.rs`) |
| `/ai/generate_block_title` | POST JSON | `generate_shared_block_title`, `app/src/server/server_api/block.rs:141-161`; caller `app/src/terminal/share_block_modal.rs:432-470` | Opening the "share block" modal | Only if the share-block modal is reachable in the login-free build (U5) | Harmless and silent: `if let Ok(resp) = response { .. }`, the error is dropped with no log (`share_block_modal.rs:458-467`). Details in D.4 |
| `/ai/generate_code_review_content` | POST JSON | `generate_code_review_content`, `app/src/server/server_api/ai.rs:4143-4164`; callers `app/src/code_review/git_actions.rs:95, 139-140` | Opening the commit dialog (commit-message autogen, `app/src/code_review/git_dialog/commit.rs:283-299`), and AI-assisted PR creation (title + description in parallel) | Only when the git commit / PR dialogs are used; gate `should_send_git_ops_ai_request` = `FeatureFlag::GitOperationsInCodeReview` && `is_git_operations_autogen_enabled` && `UserWorkspaces::is_git_operations_ai_enabled()` (`app/src/code_review/git_dialog/mod.rs:119-123`) | Harmless. Commit: `log::warn!("Failed to autogenerate commit message: {err}")` and the placeholder reverts to the manual prompt (`commit.rs:269-273`). PR: falls back to `gh pr create --fill` (doc comment `git_actions.rs:110-113`). Uses plain `error_for_status()?`, `anyhow::Error`. Request `{"output_type": "commit_message"|"pr_title"|"pr_description", "diff": String, "branch_name"?: String, "commit_messages"?: [String]}` (`skip_serializing_if` empty), response `{"content": String}` (`app/src/ai/generate_code_review_content/api.rs:3-24`). Note `{"content":""}` is treated as failure for commit ("AI returned an empty commit message", `git_actions.rs:103-105`) |
| `/ai/multi-agent` | POST protobuf body, SSE response | `generate_multi_agent_output_with_dispatch_observer`, `crates/warp_multi_agent_client/src/lib.rs:59-143`; URL built at `:152-167` | Every Agent Mode request (and legacy passive code-diff / unit-test follow-ups) | On agent use | Covered elsewhere. User-visible agent error |
| `/ai/passive-suggestions` | POST protobuf body, SSE response | same function; chosen when the request input is `GeneratePassiveSuggestions` (`lib.rs:143-150`, `:161-162`) | MAA passive suggestions after blocks / agent turns | Prompt-suggestion use is gated by `PromptSuggestionsViaMAA` (off here); other senders of `GeneratePassiveSuggestions` (`app/src/ai/agent/api/convert_to.rs:132`) not traced | Covered elsewhere |
| `/agent-mode-evals/{generate_am_query_suggestions,multi-agent,passive-suggestions}` | POST | `server_api.rs:1237-1240`; `warp_multi_agent_client/src/lib.rs:156-160` | Only with cargo feature `agent_mode_evals` | No | n/a |
| `/api/v1/agent/...` (`agent/run`, `agent/runs?limit=`, `agent/runs/{id}`, `/followups`, `/previews`, `/attachments/prepare`, `/attachments/download`, `/handoff/attachments`, `/transcript`, `/event-sequence`, `/client-events`, `/environment-snapshot`, `/conversation`, `agent/conversations/{id}`) | GET/POST JSON | public-API helpers at `server_api.rs:807, 846, 971, 1024, 1057`; paths in `app/src/server/server_api/ai.rs:1268, 1340, 2532, 3195, 3283, 3293, 3932, 3949, 3962, 3985, 3997, 4065, 4088, 4101, 4125-4141` | Cloud agent runs / conversations | Cloud-agent features are in `LOCAL_BUILD_DISABLED_FLAGS` (`crates/warp_features/src/lib.rs`), so not expected; individual call sites not traced | Not analysed |
| `/api/v1/agent/events/stream?...` | GET SSE | `server_api.rs:691, 729, 764` | Cloud agent event streaming | As above | Not analysed |
| `/api/v1/harness-support/...` (`pending-inputs`, `inputs/delivered`, `resolve-prompt`, `transcript`, `external-conversation`, `conversation-data`, `block-snapshot`, `report-artifact`, `screenshot-upload-target`, `publish-pr-media`, `media-artifact-links`, `notify-user`, `wait-for-events`, `finish-task`, `report-shutdown`, `upload-snapshot`, `commit-snapshot`, `usage`) | GET/POST | `app/src/server/server_api/harness_support.rs:582-892`; `ai.rs:2333, 2366`; `harness_usage/publication.rs:180` | Third-party harness / cloud task support | Not in normal interactive terminal use | Not analysed |

Search coverage: `grep` for `/ai/` and `"ai/` string literals across `app/src` and `crates` (excluding `target/`) finds only the seven `/ai/*` format strings at `server_api.rs:1177, 1206, 1243, 1274, 1306`, `server_api/ai.rs:4149`, `server_api/block.rs:147`, plus the two segments built in `crates/warp_multi_agent_client/src/lib.rs:161-165`. No other `/ai/` HTTP path exists in the client source.

---

### D.4 Detail for `/ai/generate_block_title` and `/ai/predict_am_queries`

#### `/ai/generate_block_title`

- `POST {server_root}/ai/generate_block_title` (`app/src/server/server_api/block.rs:145-148`); bearer if available; **no** `X-Warp-Team-Uid`; `.json(&request).send().await?.error_for_status()?.json().await?` (`:149-159`); returns `anyhow::Error` on failure.
- Structs (`app/src/ai/generate_block_title/api.rs:3-12`):
  ```rust
  #[derive(Serialize, Deserialize)]
  pub struct GenerateBlockTitleRequest {
      pub command: String,
      pub output: String,
  }

  #[derive(Serialize, Deserialize)]
  pub struct GenerateBlockTitleResponse {
      pub title: String,
  }
  ```
  `title` is required; unknown fields ignored.
- Gate (`app/src/terminal/share_block_modal.rs:1158-1163`):
  ```rust
  FeatureFlag::SharedBlockTitleGeneration.is_enabled()
      && AISettings::as_ref(ctx).is_shared_block_title_generation_enabled(ctx)
      && UserWorkspaces::ai_allowed_for_team(workspaces.team_for_view(ctx))
  ```
  The flag is default-on (`app/Cargo.toml:555`, `app/src/features.rs:201-202`); the setting defaults to true (`settings/ai.rs:1341-1343`).
- Trigger: when the share-block modal opens for a block (`share_block_modal.rs:432-453`), request built from `block.get_block_content_summary(terminal_width, 100, 200)`.
- Result handling (`share_block_modal.rs:457-468`): on `Ok`, sets the title editor text only `if !editor.is_dirty(ctx)`; on `Err`, nothing (no log, no UI).
- Minimal neutral response: `{"title":""}` (200). It sets an empty title into an untouched editor, equivalent to no suggestion. A 404 is equally invisible and logs nothing.

#### `/ai/predict_am_queries`

- `POST {server_root}/ai/predict_am_queries` (`server_api.rs:1273-1276`); `X-Warp-Team-Uid` if scoped; bearer if available; `error_for_status_with_body()` + `.json()`; `AIApiError` as D.0.
- Structs (`app/src/ai/predict/predict_am_queries/api/request.rs`, `response.rs`):
  ```rust
  #[derive(Debug, Serialize, Deserialize)]
  pub struct PredictAMQueriesRequest {
      pub context_messages: Vec<String>,
      pub partial_query: String,
      pub system_context: Option<String>,
  }

  #[derive(Debug, Serialize, Deserialize)]
  pub struct PredictAMQueriesResponse {
      pub suggestion: String,
  }
  ```
  `system_context` has no `skip_serializing_if` here (serialises as `null` when absent). `suggestion` is required.
- Request content (`input.rs:14427-14446`): one context message `json!({"command","output","exit_code","pwd"})` for the last completed user block, `partial_query` = current buffer text.
- Trigger and gates (`input.rs:10606-10617`):
  ```rust
  if Self::is_nl_ai_autosuggestion_triggering_event(event)
      && FeatureFlag::PredictAMQueries.is_enabled()
      && AISettings::as_ref(ctx).is_natural_language_autosuggestions_enabled(ctx)
      && is_ai_input_enabled
      && !self.buffer_text(ctx).is_empty()
  ```
  then debounced by `pub const DEBOUNCE_AI_QUERY_PREDICTION_PERIOD: Duration = Duration::from_millis(250);` (`input.rs:391`, wiring `:3505-3514`). `predict_am_query` additionally returns if there is no `last_user_block_completed` (`:14392-14395`) or no active session. `PredictAMQueries` comes only from cargo feature `predict_am_queries` (`app/src/features.rs:167-168`, `app/Cargo.toml:839`), which is not default and not in `RELEASE_FLAGS`, so this endpoint is not expected to fire in this build.
- Error handling (`input.rs:14450-14456`): `log::warn!("Failed to fetch predicted queries: {err}")`, result `None`, no UI, no retry.
- Minimal neutral response: `{"suggestion":""}` (200). The callback calls `set_autosuggestion("", AutosuggestionType::AgentModeQuery{..})` if the buffer is unchanged (`:14458-14474`); an empty text is an inactive autosuggestion (`editor/view/mod.rs:1970-1975`). No log line.

---

### D.5 UNKNOWNs

- **U1** Whether the login-free local user counts as non-anonymous, i.e. whether `is_any_ai_enabled` is actually true in this build. `User::local` is `..Self::test()` (`crates/warp_server_auth/src/user.rs:194-207`); `User::test()` and `is_logged_in()` were not opened. Experiment: run the build against a stub that logs requests, execute `ls`; if neither `/ai/generate_input_suggestions` nor `/ai/generate_am_query_suggestions` arrives, check this gate first. (The repo's recent commit "Record the two AI requests seen when a command is typed" suggests they do fire.)
- **U2** JSON encodings of `BlockId`, `BlockIndex`, `ExitCode` inside `block_context` and inside the `context_messages` JSON string. Find out by logging one request body, or read their `Serialize` impls in `crates/warp_terminal/src/model` and `crates/warp_core/src/command`.
- **U3** Inner shape of `system_context` (`WarpAiExecutionContext::to_json_string()`, crate `ai_types`). Opaque string to the stub; log one request to see it.
- **U4** Whether an empty-text autosuggestion state (from `"most_likely_action":""`) produces any visual artefact. Code says it is not "active" (`editor/view/mod.rs:1970-1975`), but rendering and `autosuggestion_ignore_view.set_current_autosuggestion(Some(""))` (`editor/view/mod.rs:3539-3541`) were not traced. Experiment: return the neutral body and look at the empty prompt after a command; if anything shows, switch to `"most_likely_action":"{}"`.
- **U5** Whether the share-block modal (and so `/ai/generate_block_title`) is reachable in the login-free build, given session/block sharing flags are disabled. Experiment: right-click a block and look for a share entry; watch the stub log.
- **U6** What workspace / `warp_ai_policy` the stub's GraphQL side returns. If it returns a workspace with `warp_ai_policy: null`, both `is_next_command_enabled()` and `is_prompt_suggestions_toggleable()` become false and neither helper is called (`billing_workspace_settings.rs:93-103`, `122-132`). Depends on the other agent's GraphQL stub.
- **U7** Exact names of the Linux-kernel-version and trace-link headers (`crates/http_client/src/lib.rs:29-50` `mod headers`); irrelevant to behaviour.
- **U8** Which code paths other than MAA prompt suggestions send `GeneratePassiveSuggestions` to `/ai/passive-suggestions` in this build, and the 404 behaviour of `/api/v1/agent/*` and `harness-support/*`; not traced.

### D.6 Surprises

1. HTTP status errors on these helpers are **not** `AIApiError::ErrorStatus`; every non-429 status becomes `AIApiError::Transport(reqwest status error)` (`server_api.rs:233-266`). There is no 401/403 special case.
2. Log severity differs between the two for the same failure. Input suggestions always log `ERROR` (`next_command_model.rs:611`). AM query suggestions log `ERROR` for 4xx (incl. 404) but only `WARN` for 5xx, connection failures, decode failures and 429 (`report_error!` + `reqwest.rs:5-45`). A stub that 404s these two produces two `ERROR` lines per command; a stub that returns the neutral 200 bodies produces none.
3. `{}` is not a valid success body for either endpoint: `commands`/`ai_queries`/`most_likely_action` and `id` are required (no `#[serde(default)]`).
4. Neither request is debounced; both fire once per completed user command and are aborted by the next command, so the stub should tolerate dropped connections.
5. The next-command request is often skipped entirely: local history can satisfy it without a server call (`next_command_model.rs:409-461`), and for AM query suggestions a static rule match on a successful command also skips the server (`legacy.rs:272-283`).
6. The prefix (per-keystroke) variant of next-command and `/ai/predict_am_queries` are both compiled out of this build by cargo features, so "per keystroke" AI helper traffic is not expected.
7. `git commit ...` succeeding diverts the legacy passive path to a unit-test suggestion sent through the multi-agent client instead of `/ai/generate_am_query_suggestions` (`legacy.rs:243-247`, `335-387`).
8. `prefix` is always serialised (as `null`), unlike the other optional request fields.
9. An empty `content` from `/ai/generate_code_review_content` is treated as an error for commit messages (warn log), so that endpoint has no truly "neutral" success body; a 404 is as harmless as anything.
