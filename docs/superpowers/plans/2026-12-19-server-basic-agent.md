# Companion Server with a Basic Agent Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A single-binary companion server that makes the patched terminal's agent work end to end on OpenAI-compatible providers (Melious, local), with a model picker and six tools: run command, wait for a running command, read files, edit files, grep, find files.

**Architecture:** An axum HTTP server speaks the terminal's wire protocol: protobuf in, server-sent events of base64url protobuf out on `/ai/multi-agent`, plus canned JSON for the GraphQL operations and helper endpoints the terminal calls. Each agent request is handled statelessly: the request's task history is converted to chat messages, one streaming chat-completions call is made, and text and tool calls are streamed back as client actions. The terminal executes tools and sends results in the next request.

**Tech Stack:** Rust 1.100.1 (same toolchain as the terminal), axum 0.8, tokio, reqwest 0.13, prost 0.14.3 with the `warp_multi_agent_api` crate at rev `c70916a6c1b491a5a430b1e9ae839ed14b30b99d`, serde/toml, tracing. Python 3 for the mock provider used in checks. Builds and checks run in the existing `warp-local-build` container via `scripts/in-container.sh`.

**Spec:** `docs/superpowers/specs/2026-12-13-warp-local-design.md` (build order step 2). Wire facts: `docs/research/agent-protocol-notes.md` (cited below as *notes §N*) and `docs/research/graphql-notes.md`. Read notes §0 and §11 before any task.

## Findings from the first run in the real terminal (Task 4)

Read before Tasks 5-8; details and log lines in notes §1, §4 and §8 (U2, U4, U7).

- **Agent input key:** this build has the AgentView feature on, so `ctrl+shift+i` is not bound outside an agent view and does nothing. `scripts/ui-agent-prompt.sh` opens a new agent conversation with `ctrl+shift+Return`. The proposed-command block runs on `Return` and rejects on `ctrl+c` (its key hints). Later UI scripts use these keys.
- **U2:** rejecting a command sends nothing; the next prompt sends `user_query` alone while the history keeps the tool call without a result. Task 5's `dangling_tool_call_gets_a_synthetic_result` is required as planned.
- **U4:** no unhandled operation during a conversation; the terminal only adds `GetRequestLimitInfo` (already answered) after each response.
- **U7:** a trailing slash on the server address is not trimmed (`//ai/multi-agent`); the server's slash collapsing must stay.
- **Echoes:** without a server echo the terminal still shows the user's prompt (as `/agent <query>`) and the reply, tool block and follow-up render, so echoes are not needed for the display. That they matter for the history the next request carries was an inference when this was written. It was observed in Task 5's run: without echoes the second request had `messages=2` (Task 4), and once the server echoed the inputs it had `messages=3`, the third being the echoed user query.
- **Server log colours:** the log has ANSI colour codes even when written to a file, unless `NO_COLOR=1` is set; `e2e-agent.sh` sets it.

## Findings from the OpenAI-compatible end-to-end runs (Task 10)

Run with `scripts/in-container.sh scripts/e2e-openai.sh all`; details in notes §5.1 (U1), §5.2, §5.3, §5.5 and §8 (U4).

- **Approvals:** the run-command block runs on `Return` (Task 4). The edit block (title is the `summary`, one tab per file) accepts on `Return` too: its hints are Accept `↵`, Refine `Ctrl C`, Edit `Ctrl Shift E`. `read_files`, `grep`, `find_files` and `wait_for_command` run without asking (the `find_files` block shows "Always allow file access for coding tasks" ticked). An `edit_files` that only creates an existing file is not shown for approval; it fails at once.
- **Model picker:** clicking the model chip in the agent input (it shows the default model's display name, "Mock Alpha") opens the `/MODEL` panel listing both display names; `Down` then `Return` chooses the second, the chip then shows "Mock Beta", and the next request carries `model=mock/beta` (the provider got `beta`). The picker choice reaches the server, so no `default_model` workaround is needed.
- **U1:** a root-task wait on a long command works with a clean UI (running dot, "Waiting for command to exit...", no extra block). The snapshot output contains the terminal's `<|cursor|>` marker.
- **read_files range:** sending the inclusive `end_line` as `end + 1` is right; lines 2-3 came back as exactly those two lines.
- **find_files:** in a directory tree with unreadable subdirectories the terminal returns an error with find's stderr and no paths.
- **Provider down:** the block shows "Could not reach mock: error sending request" once, followed by the terminal's own "The LLM is currently unavailable."; one `agent_request`, no re-send.

## Global Constraints

- One binary, `warp-local-server`, and one TOML config file. No database in this plan.
- No conversation state between requests.
- Listens on `127.0.0.1:8787` by default. Binding a non-loopback address without a `token` is a startup error.
- When a token is set, every request must carry `Authorization: Bearer <token>`; otherwise 401. Plain HTTP only.
- Provider keys and the token are never written to logs.
- Never contact a host that is not a configured provider `base_url`.
- Unknown paths and unknown GraphQL operations get HTTP 404 and one log line naming them (notes §8: 404 is the answer the terminal is known to tolerate).
- Provider and configuration failures are reported in-band on a 200 event stream (`finished{internal_error|invalid_api_key|llm_unavailable|context_window_exceeded}`), never as an HTTP error: the terminal re-sends HTTP failures three times (notes §2).
- Prompts are files the user can edit without rebuilding.
- Protocol types come from the pinned `warp_multi_agent_api` revision; never hand-written.
- `StreamInit.run_id` is always empty; `should_refresh_model_config` is always false (notes §3, addendum 4).
- A shell command proposed by the model is marked `is_risky = true`, `is_read_only = false` unless the model explicitly said otherwise (notes §5.1).
- Client patches stay in the `patches/` series (currently 0001-0007) and are exported with `scripts/export-patches.sh`.
- Commits end with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.

## Review Focus

1. **Provider down or key rejected:** the user sees one readable error in the agent block naming the provider; the terminal does not re-send. Test in Task 8 (`provider_failure_is_reported_in_band`).
2. **User rejects a tool call, then types a new prompt:** history holds a tool call without a result; the provider must still get a valid conversation. Test in Task 5 (`dangling_tool_call_gets_a_synthetic_result`).
3. **A command runs longer than two seconds:** the terminal returns a snapshot, not a result; the model must be able to wait for it. Tests in Task 6 (`snapshot_result_tells_the_model_how_to_wait`) and Task 10.
4. **The user stops a response:** the terminal drops the connection; the server must stop the provider call. Test in Task 8 (`dropping_the_response_cancels_the_provider_stream`).
5. **The model returns malformed tool arguments or an unknown tool:** the user must not see a broken block; the server asks the model again, at most twice. Test in Task 8 (`bad_tool_arguments_are_repaired_without_reaching_the_terminal`).

## File Structure

```
server/
  Cargo.toml, Cargo.lock, rust-toolchain.toml
  config.example.toml
  prompts/system.md              default system prompt, embedded and overridable
  src/main.rs                    CLI, startup, logging
  src/config.rs                  Config types, load, validate
  src/http.rs                    router, auth, unknown-request logging
  src/sse.rs                     ResponseEvent -> SSE frame
  src/graphql.rs                 canned GraphQL answers, model list
  src/helpers.rs                 /ai/generate_* neutral answers
  src/provider/mod.rs            Provider trait and chat types
  src/provider/openai.rs         OpenAI-compatible streaming client
  src/provider/scripted.rs       fixed-script provider for tests and the early proof
  src/agent/mod.rs               /ai/multi-agent handler (the turn)
  src/agent/events.rs            builders for ResponseEvent / ClientAction
  src/agent/history.rs           Request -> chat messages, echo messages
  src/agent/tools.rs             tool catalogue: schemas, call parsing, result rendering
  src/agent/context.rs           system prompt assembly
  src/agent/budget.rs            context-window guard
  tests/                         integration tests (one file per task that needs HTTP)
tools/mockllm/mockllm.py         scripted OpenAI-compatible provider for end-to-end checks
tools/mockllm/test_mockllm.py
tools/mockllm/check_e2e.py       pass conditions of an end-to-end run (server log, mock log, files)
tools/mockllm/e2e/               mock server config, per-scenario mock scripts and expectations
scripts/build-server.sh          cargo build/test of server/ in the container
scripts/e2e-agent.sh             terminal + server + mock provider, headless
scripts/e2e-openai.sh            the end-to-end scenarios on the OpenAI-compatible path
scripts/ui-agent-prompt.sh       xdotool steps: agent mode, prompt, approve
scripts/ui-model-picker.sh       xdotool steps: open the model picker, choose, prompt
packaging/warp-local-server/     PKGBUILD, systemd user unit
docs/server.md                   setup and configuration
```

Each `src/*.rs` has its unit tests in a sibling `*_tests.rs` included with `#[cfg(test)] #[path = "..."] mod tests;`.

---

### Task 1: Server scaffold and configuration

**Files:**
- Create: `server/Cargo.toml`, `server/rust-toolchain.toml`, `server/src/main.rs`, `server/src/config.rs`, `server/src/config_tests.rs`, `server/config.example.toml`, `scripts/build-server.sh`
- Modify: `.gitignore` (add `server/target/`)

**Interfaces:**
- Produces:
  ```rust
  pub struct Config { pub listen: SocketAddr, pub token: Option<String>, pub default_model: String,
                      pub prompts_dir: Option<PathBuf>, pub providers: Vec<ProviderConfig> }
  pub struct ProviderConfig { pub name: String, pub kind: ProviderKind, pub base_url: String,
                              pub api_key: Option<String>, pub api_key_env: Option<String>,
                              pub models: Vec<ModelConfig> }
  pub enum ProviderKind { OpenAi, Scripted }          // TOML: "openai" (default), "scripted"
  pub struct ModelConfig { pub id: String, pub display_name: Option<String>,
                           pub context_window: u32 /* default 128000 */, pub vision: bool }
  impl Config {
      pub fn load(path: &Path) -> Result<Config, ConfigError>;
      pub fn from_toml(text: &str) -> Result<Config, ConfigError>;
      /// "<provider name>/<model id>" for every configured model, in config order.
      pub fn model_ids(&self) -> Vec<String>;
      /// Resolves a wire model id. "auto", "", "cli-agent-auto" and unknown ids resolve to default_model.
      pub fn resolve_model(&self, wire_id: &str) -> (&ProviderConfig, &ModelConfig);
  }
  impl ProviderConfig { pub fn resolved_api_key(&self) -> Result<Option<String>, ConfigError>; }
  ```
- CLI: `warp-local-server [--config <path>] [--check-config]`. Default path `$XDG_CONFIG_HOME/warp-local-server/config.toml` (fallback `~/.config/...`). `--check-config` prints `config ok: N providers, M models, default <id>` and exits 0, or the error and exits 2.
- `scripts/build-server.sh [test|build]`: runs `cargo test --locked` or `cargo build --release --locked` in `/work/server` with `CARGO_TARGET_DIR=/target/server`. Invoke as `scripts/in-container.sh scripts/build-server.sh test`.

- [ ] **Step 1: Write the failing tests** in `config_tests.rs`:
  - `minimal_config_gets_defaults`: one provider `melious` with model `glm-5.3`, `default_model = "melious/glm-5.3"`; assert `listen == 127.0.0.1:8787`, `token == None`, `kind == OpenAi`, `context_window == 128000`.
  - `non_loopback_listen_requires_a_token`: `listen = "0.0.0.0:8787"` without token is `Err(ConfigError::TokenRequired)`; with `token = "x"` is `Ok`. `[::1]:8787` without token is `Ok`.
  - `blank_token_counts_as_missing`: `token = "  "` with `0.0.0.0` is `TokenRequired`.
  - `default_model_must_exist`: `default_model = "melious/nope"` is `Err(ConfigError::UnknownDefaultModel(_))`.
  - `duplicate_ids_are_rejected`: two providers named `a`, or two models `m` in one provider, is `Err(ConfigError::Duplicate(_))`.
  - `names_must_not_contain_a_slash_in_the_provider`: provider `a/b` is rejected; model id `org/model` is accepted and resolves from `a/org/model`.
  - `no_providers_is_an_error`.
  - `base_url_must_be_http_or_https`.
  - `resolve_model_falls_back_to_default`: `"auto"`, `""`, `"cli-agent-auto"`, `"unknown/x"` all return the default; `"melious/glm-5.3"` returns itself.
  - `api_key_and_api_key_env_together_are_rejected`; `api_key_env` naming an unset variable makes `resolved_api_key()` an error naming the variable (not at load time, so `--check-config` works without secrets).
  - `debug_output_hides_secrets`: `format!("{config:?}")` contains neither the token nor an `api_key` value.
- [ ] **Step 2: Run** `scripts/in-container.sh scripts/build-server.sh test`. Expected: compile failure, `config` items missing.
- [ ] **Step 3: Implement** `config.rs` and `main.rs` (`clap` for arguments; `tracing_subscriber` to stderr, level from `WARP_LOCAL_SERVER_LOG`, default `info`). `Cargo.toml` pins `warp_multi_agent_api` by git rev and `prost`/`prost-types` to `0.14.3`. `rust-toolchain.toml` channel `1.100.1`.
- [ ] **Step 4: Write `config.example.toml`** with a Melious provider (`base_url = "https://api.melious.ai/v1"`, `api_key_env = "MELIOUS_API_KEY"`, two models with placeholder ids the user replaces, marked by a comment), a commented local provider (`http://127.0.0.1:11434/v1`, no key), and every top-level key with a one-line comment. Add test `example_config_parses` loading it.
- [ ] **Step 5: Run tests.** Expected: all pass. Run `--check-config` against the example: prints `config ok: 1 providers, 2 models, default melious/...`.
- [ ] **Step 6: Commit** `server: scaffold and configuration`.

### Task 2: Protocol front

**Files:**
- Create: `server/src/http.rs`, `server/src/sse.rs`, `server/src/graphql.rs`, `server/src/helpers.rs`, their `*_tests.rs`, `server/tests/front.rs`
- Modify: `server/src/main.rs`

**Interfaces:**
- Consumes: `Config` (Task 1).
- Produces:
  ```rust
  pub struct AppState { pub config: Arc<Config>, pub providers: Arc<Providers> }   // Providers from Task 3; until then an empty placeholder type in http.rs
  pub fn router(state: AppState) -> axum::Router;
  pub fn sse_frame(event: &ResponseEvent) -> String;      // "data: <base64url, padded>\n\n"
  pub fn graphql_answer(config: &Config, operation: &str) -> Option<serde_json::Value>;
  ```
- Routes: `POST /graphql/v2`, `POST /ai/generate_input_suggestions`, `POST /ai/generate_am_query_suggestions`, `GET /healthz` (200 `ok`, no auth), and a fallback. `/ai/multi-agent` and `/ai/passive-suggestions` are added in Task 3. Paths are matched after collapsing repeated slashes (notes §1: a trailing slash in the terminal's server address yields `//ai/...`).

- [ ] **Step 1: Write the failing tests.**
  - `sse_tests.rs` `frame_is_url_safe_padded_base64_of_the_event`: build `ResponseEvent{ init{ conversation_id: "c", request_id: "r" } }`; strip `data: ` and `\n\n`; decode with `base64::engine::general_purpose::URL_SAFE`; `ResponseEvent::decode` equals the input. A second case with bytes that produce `-`/`_` and padding asserts the text contains no `+` or `/`.
  - `graphql_tests.rs`, one test per operation asserting the exact JSON from notes §8: `GetConversationUsage`, `GetRequestLimitInfo` (`isUnlimited: true`, `requestLimit: 1000000`, `requestLimitRefreshDuration: "MONTHLY"`), `GetAvailableHarnesses`, `UserGithubInfo` (root field `userGithubInfo`), `GetReferralInfo` (`numberClaimed: 0`).
  - `model_choices_list_every_configured_model`: for a config with `melious/glm-5.3` (display "GLM 5.3", context 200000) and `local/qwen`, `GetFeatureModelChoices` returns the notes §7 shape: `__typename: "UserOutput"`, one workspace, the five categories each with `defaultId` = the default model and `choices` in config order; each choice has `id`, `displayName`, `baseModelName`, `disableReason: null`, `provider: "UNKNOWN"`, `visionSupported` from config, `contextWindow {isConfigurable: false, min: 0, max: 0, default: <context_window>}`, and every nullable field present as `null`.
  - `drive_and_workspace_polls_are_not_answered`: `graphql_answer` returns `None` for `GetUpdatedCloudObjects` and `GetWorkspacesMetadataForUser` (answering the first with 200 opens the terminal's sync queue, which belongs to the Drive plan; `docs/research/graphql-notes.md` B5.6).
  - `tests/front.rs` (router driven with `tower::ServiceExt::oneshot`):
    - `graphql_dispatches_on_operation_name_in_body_or_query`: `?op=GetReferralInfo` with a body lacking `operationName`, and the reverse, both return 200 JSON.
    - `unknown_operation_is_404`, `unknown_path_is_404`.
    - `token_is_enforced_when_configured`: no header and wrong token give 401; right token 200; `/healthz` needs none. With no token configured, requests without a header pass.
    - `doubled_slash_paths_are_served`: `POST //graphql/v2?op=GetReferralInfo` is 200.
    - `helper_endpoints_return_neutral_bodies`: exact bodies `{"commands":[],"ai_queries":[],"most_likely_action":""}` and `{"id":"","suggestion":null}` (notes §10).
- [ ] **Step 2: Run tests.** Expected: fail, items missing.
- [ ] **Step 3: Implement.** Token comparison uses `subtle::ConstantTimeEq`. The fallback and unknown operations log at `warn`: `unhandled method=<M> path=<P> operation=<name or ->`, never headers or bodies. `main.rs` binds `config.listen` and logs `listening on <addr>`.
- [ ] **Step 4: Run tests.** Expected: pass.
- [ ] **Step 5: Commit** `server: protocol front with canned GraphQL answers and model list`.

### Task 3: Agent turn with a scripted provider

**Files:**
- Create: `server/src/provider/mod.rs`, `server/src/provider/scripted.rs`, `server/src/agent/mod.rs`, `server/src/agent/events.rs`, `*_tests.rs`, `server/tests/turn.rs`
- Modify: `server/src/http.rs` (routes), `server/src/main.rs`

**Interfaces:**
- Produces:
  ```rust
  pub enum Role { System, User, Assistant, Tool }
  pub struct ToolCallRequest { pub id: String, pub name: String, pub arguments: String /* JSON text */ }
  pub struct ChatMessage { pub role: Role, pub content: String,
                           pub tool_calls: Vec<ToolCallRequest>, pub tool_call_id: Option<String> }
  pub struct ToolSpec { pub name: String, pub description: String, pub parameters: serde_json::Value }
  pub struct ChatRequest { pub model: String, pub messages: Vec<ChatMessage>, pub tools: Vec<ToolSpec> }
  pub enum ProviderEvent { TextDelta(String), ToolCall(ToolCallRequest) }
  pub enum ProviderError { InvalidApiKey, Unavailable(String), ContextWindowExceeded, Other(String) }
  pub type ProviderStream = futures::stream::BoxStream<'static, Result<ProviderEvent, ProviderError>>;
  #[async_trait] pub trait Provider: Send + Sync {
      async fn stream(&self, request: ChatRequest) -> Result<ProviderStream, ProviderError>;
  }
  pub struct Providers;  // built from Config; fn get(&self, provider_name: &str) -> Arc<dyn Provider>
  ```
  `events.rs`: `init(conversation_id, request_id)`, `create_task(task_id)`, `add_messages(task_id, Vec<Message>)`, `append_text(task_id, message_id, delta)` (mask path `agent_output.text`), `finished_done()`, `finished_error(FinishError)` with `enum FinishError { Internal(String), InvalidApiKey{provider, model}, LlmUnavailable, ContextWindowExceeded }`, and `new_message(task_id, request_id) -> Message` filling `id` (UUID v4), `task_id`, `request_id`, `timestamp`.
- `ScriptedProvider`: if the last chat message has role `Tool`, emits text `Scripted: the command printed <content>`; otherwise emits text deltas `Scripted `, `reply.` and one tool call `run_shell_command` with arguments `{"command":"echo warp-local-proof","is_read_only":true,"is_risky":false}`.
- Turn rules implemented here (notes §3): `init` first; `create_task` only when `request.task_context.tasks` is empty, else reuse the root task id (the task without `dependencies.parent_task_id`); conversation id from `request.metadata.conversation_id` or a new UUID; first text chunk as `add_messages_to_task`, later chunks as `append_to_message_content`; tool calls as one complete message each after the text; then `finished{done}`; one logical step per `client_actions` event.
- In this task the chat messages passed to the provider are only: a `User` message per `user_query` input and a `Tool` message per `tool_call_result` input (content = the finished command's output). History conversion, echoes and real tools arrive in Tasks 5-6. Only `run_shell_command` calls are converted here.
- Log lines (the end-to-end check greps these): `agent_request conversation=<id> model=<wire id> inputs=<comma list of user_query|tool_call_result:<tool>|resume|other:<name>> tasks=<n> messages=<n>` and `agent_finished request=<id> reason=<done|internal_error|...> text_chars=<n> tool_calls=<comma list or ->`.

- [ ] **Step 1: Write the failing tests** in `tests/turn.rs` using a helper `post_agent(router, Request) -> Vec<ResponseEvent>` (asserts status 200 and `content-type: text/event-stream`, splits frames, decodes).
  - `first_request_creates_the_task_and_streams_text`: request with empty `task_context`, one `user_query "hi"`. Events: `[0]` is `init` with non-empty `conversation_id` and `request_id`, empty `run_id`; a later `client_actions` has `create_task`; text arrives as one `add_messages_to_task` with `agent_output.text == "Scripted "` followed by an `append_to_message_content` for the same message id with text `reply.` and mask paths `["agent_output.text"]`; a `tool_call` message with `run_shell_command.command == "echo warp-local-proof"`, `is_read_only == true`, non-empty `tool_call_id`; last event is `finished` with `done`.
  - `every_message_carries_id_task_request_and_timestamp`.
  - `later_request_does_not_create_a_task`: request with one task `T` and `metadata.conversation_id = "C"`; no `create_task` anywhere; `init.conversation_id == "C"`; all actions name task `T`.
  - `tool_result_request_gets_the_follow_up_text`: input `tool_call_result{ run_shell_command{ command_finished{ output: "warp-local-proof\n" } } }`; the streamed text contains `warp-local-proof` and there is no tool call.
  - `passive_suggestions_get_init_and_done_only` on `/ai/passive-suggestions`.
  - `undecodable_body_is_400` (a 4xx is not retried, notes §2).
- [ ] **Step 2: Run tests.** Expected: fail.
- [ ] **Step 3: Implement.** The response body is a stream fed by a `tokio::sync::mpsc` channel from a spawned turn task.
- [ ] **Step 4: Run tests.** Expected: pass.
- [ ] **Step 5: Commit** `server: agent turn over a scripted provider`.

### Task 4: Early proof in the real terminal

The spec's first experiment, run as soon as the skeleton exists: the stock agent UI shows a streamed reply and one tool call. The scripted provider needs nothing beyond Task 3; the terminal sends the model id `auto`, which resolves to the default model. **Gate:** if this cannot be made to pass, stop and report what the terminal logged; do not continue to Task 5.

**Files:**
- Create: `scripts/e2e-agent.sh`, `scripts/ui-agent-prompt.sh`
- Modify: `docker/Dockerfile.build` only if a tool is missing

**Interfaces:**
- `scripts/e2e-agent.sh <server-config> [VAR=value...]` (run inside the container): starts `/target/server/release/warp-local-server --config <server-config>` with its log in `$WARP_OUT/server.log`, waits for `/healthz`, runs `scripts/netcheck.sh` with `WARP_UI_SCRIPT=scripts/ui-agent-prompt.sh`, `WARP_SERVER_ROOT_URL=http://127.0.0.1:8787` and `NETCHECK_SECONDS=20`, stops the server, and exits 0 only if netcheck exits 0 and `server.log` contains, in order, an `agent_request` line with `inputs=user_query`, an `agent_finished` line with `tool_calls=run_shell_command`, an `agent_request` line with `inputs=tool_call_result:run_shell_command`, and an `agent_finished` line with `reason=done tool_calls=-`.
- `scripts/ui-agent-prompt.sh`: focuses the window (as `scripts/ui-tour.sh` does), presses `ctrl+shift+i` (agent input mode, `upstream/app/src/terminal/view/init.rs:255`), types `say hello and run the proof command`, presses Return, takes `agent-1-sent`, waits 4 s, takes `agent-2-proposed`, approves the command, waits 5 s, takes `agent-3-done`.

- [ ] **Step 1: Write both scripts** with the approval step left as pressing Return, and a scripted-provider config in `build/e2e/scripted.toml`.
- [ ] **Step 2: Build and run.** `scripts/in-container.sh scripts/build-server.sh build`, then `scripts/in-container.sh scripts/e2e-agent.sh /work/build/e2e/scripted.toml`. Read `agent-2-proposed.png`. If the command block waits for approval and Return did not run it, read the key hint on the block's run button in the screenshot and use that key in `ui-agent-prompt.sh`; re-run.
- [ ] **Step 3: Check the evidence.** Expected: exit 0; `agent-3-done.png` shows the reply text `Scripted reply.`, a block for `echo warp-local-proof` with its output, and the follow-up text containing `warp-local-proof`; netcheck reports 0 hostnames and 0 off-machine addresses.
- [ ] **Step 4: Settle the open questions that need the running terminal** and write the answers into `docs/research/agent-protocol-notes.md` under each UNKNOWN: U2 (reject the command instead of approving, then send a second prompt; record the request's inputs from `server.log` at debug level), U4 (operations the server logged as `unhandled` during the conversation), U7 (repeat once with a trailing slash on the server address). Fix the server where an answer contradicts Task 3, with a test; note anything that changes what Tasks 5-8 must do at the top of this plan.
- [ ] **Step 5: Commit** `End-to-end agent check with the scripted provider`.

### Task 5: History and echoes

**Files:**
- Create: `server/src/agent/history.rs`, `server/src/agent/history_tests.rs`
- Modify: `server/src/agent/mod.rs`, `server/tests/turn.rs`

**Interfaces:**
- Consumes: chat types (Task 3).
- Produces:
  ```rust
  pub struct Turn { pub conversation_id: String, pub task_id: String, pub is_first: bool,
                    pub wire_model: String, pub supported_tools: Vec<ToolType>,
                    pub history: Vec<ChatMessage>,      // root task messages, then new inputs
                    pub echoes: Vec<Message>,           // to send back before any model output
                    pub kind: TurnKind }
  pub enum TurnKind { Inputs, Resume, Unsupported(&'static str) }
  pub fn read_request(request: &Request, ids: &mut dyn IdSource) -> Turn;
  pub trait IdSource { fn next(&mut self) -> String; }   // UUID v4 in production, counter in tests
  ```
  Rendering of a tool result into chat content is delegated to `tools::render_result` (Task 6); until Task 6 lands use the Task 3 behaviour behind the same function name.

- [ ] **Step 1: Write the failing tests** (`history_tests.rs`, requests built with the generated types):
  - `history_maps_message_kinds`: task messages `user_query "a"`, `agent_output "b"`, `tool_call K run_shell_command`, `tool_call_result K` produce roles `[User, Assistant, Tool]` where the assistant message has content `b` and one tool call with id `K` (an `agent_output` directly followed by tool calls merges into one assistant message; consecutive tool calls merge too).
  - `new_inputs_follow_history_in_order`: inputs `[tool_call_result K2, user_query "next"]` appear after the history as `[Tool, User]`.
  - `dangling_tool_call_gets_a_synthetic_result`: history has `tool_call K` with no result, then input `user_query`; output has a `Tool` message for `K` with content `The user cancelled this tool call.` placed directly after the assistant message.
  - `cancel_result_in_history_is_rendered_as_cancelled`: `tool_call_result{cancel}` gives the same content.
  - `reasoning_and_bookkeeping_messages_are_skipped`: `agent_reasoning`, `model_used`, `server_event` produce nothing.
  - `echoes_rewrap_inputs_as_history_messages`: input `user_query{query, referenced_attachments, mode}` with `input.context` set yields a `Message.user_query` carrying the same fields plus `context`; input `tool_call_result{read_files}` (request field 3) yields `Message.tool_call_result` with the `read_files` variant (history field 5) and the same `tool_call_id`. One case per result variant used in this plan: `run_shell_command`, `read_files`, `apply_file_diffs`, `grep`, `file_glob_v2`, `read_shell_command_output` (notes §4 table).
  - `root_task_is_the_one_without_a_parent` when two tasks are present.
  - `model_and_tools_are_read_from_settings`: `wire_model` from `settings.model_config.base`; `supported_tools` copied.
  - `resume_and_other_inputs_are_classified`: `resume_conversation` is `Resume` with no echoes; `query_with_canned_response{query}` is `Inputs` treated as a user query; `init_project_rules` is `Unsupported("init_project_rules")`.
  - Add to `tests/turn.rs` `inputs_are_echoed_before_model_output`: the user-query echo (and on the first request `create_task`) precede the first `agent_output`; and `unsupported_input_finishes_with_a_message`: `finished{internal_error}` whose message is `This build's server does not support "init_project_rules" yet.`, after `init`.
- [ ] **Step 2: Run tests.** Expected: fail.
- [ ] **Step 3: Implement** `read_request` and switch the turn to it. For `Resume`, the provider is called with the history as is.
- [ ] **Step 4: Run tests.** Expected: pass (Task 3's tests still pass).
- [ ] **Step 5: Commit** `server: stateless history conversion and input echoes`.

### Task 6: Tool catalogue

**Files:**
- Create: `server/src/agent/tools.rs`, `server/src/agent/tools_tests.rs`
- Modify: `server/src/agent/history.rs` (use `render_result`), `server/src/agent/mod.rs`

**Interfaces:**
- Produces:
  ```rust
  /// Specs for the tools the terminal listed in supported_tools, in the fixed order below.
  pub fn specs(supported: &[ToolType]) -> Vec<ToolSpec>;
  /// A model function call -> the protocol tool call. Err text is written for the model.
  pub fn parse_call(call: &ToolCallRequest, supported: &[ToolType]) -> Result<message::ToolCall, String>;
  /// A tool result (history or request side, already re-wrapped) -> text for the model.
  pub fn render_result(result: &message::ToolCallResult) -> String;
  /// The function name for a tool call in history, for chat conversion.
  pub fn call_name_and_arguments(call: &message::ToolCall) -> Option<(String, String)>;
  ```
- Function names, argument schemas and mapping (notes §5):

  | Function | Arguments (JSON) | Protocol call | Offered when `supported_tools` has |
  |---|---|---|---|
  | `run_shell_command` | `command` (required), `is_read_only` (bool, default false), `is_risky` (bool, default true), `uses_pager` (bool, default false) | `RunShellCommand` | `RUN_SHELL_COMMAND` |
  | `wait_for_command` | `command_id` (required), `seconds` (integer 1-120, optional; absent means until it finishes) | `ReadShellCommandOutput` with `duration` or `on_completion` | `READ_SHELL_COMMAND_OUTPUT` |
  | `read_files` | `files`: array of `{path, start_line?, end_line?}` (1-based, inclusive) | `ReadFiles` | `READ_FILES` |
  | `edit_files` | `summary` (required), `edits`: array of `{path, search, replace}`, `new_files`: array of `{path, content}`, `deleted_files`: array of paths; at least one of the three non-empty | `ApplyFileDiffs` (`diffs`, `new_files` with `allow_overwrite = false`, `deleted_files`) | `APPLY_FILE_DIFFS` |
  | `grep` | `queries` (array, required, non-empty), `path` (default `.`) | `Grep` | `GREP` |
  | `find_files` | `patterns` (array, required, non-empty), `search_dir` (default `.`) | `FileGlobV2` | `FILE_GLOB_V2` |

  An empty `supported_tools` list means all six are offered. Descriptions must state: for `grep`, that results are file paths and line numbers only and `read_files` shows the text; for `run_shell_command`, that commands still running after about two seconds return a `command_id` to pass to `wait_for_command`; for `is_risky`, "true unless the command only reads state".
- Before writing the `edit_files` and `grep` descriptions, read `upstream/crates/ai/src/diff_validation` and `run_ripgrep` in `upstream/app/src/ai/blocklist/action_model/execute/grep.rs` and state in the description what they establish about `search` matching and whether queries are regular expressions (notes U5). Record what you found in the commit message.

- [ ] **Step 1: Write the failing tests** (`tools_tests.rs`):
  - `specs_follow_supported_tools`: with `[RUN_SHELL_COMMAND, GREP]` names are `["run_shell_command", "grep"]`; with `[]` all six in table order; each `parameters` is a JSON schema object with `type: "object"` and the required keys above.
  - `shell_command_defaults_to_risky`: arguments `{"command":"rm -rf x"}` give `is_risky == true`, `is_read_only == false`; explicit `{"is_read_only":true,"is_risky":false}` is honoured.
  - `wait_for_command_maps_seconds_and_completion`: `{"command_id":"c","seconds":30}` gives `duration` 30 s; without `seconds` gives `on_completion`; `seconds: 500` is clamped to 120.
  - `read_files_maps_line_ranges`; `edit_files_maps_edits_new_and_deleted_files`; `grep_and_find_files_default_to_the_current_directory`.
  - `bad_calls_are_explained`: unknown name gives `Err` containing the name and the list of available names; invalid JSON gives `Err` starting `Arguments were not valid JSON`; missing `command` names the field; `edit_files` with nothing to do is an error; a tool not in `supported` is `Err` saying it is not available in this session.
  - `call_name_and_arguments_round_trips`: for each of the six, `parse_call` then `call_name_and_arguments` then `parse_call` yields the same protocol call.
  - Result rendering, one test each:
    - `finished_command_shows_exit_code_and_output`: contains `exit code 0` and the output.
    - `snapshot_result_tells_the_model_how_to_wait`: a `long_running_command_snapshot` renders `Still running (command_id <id>). Output so far:` plus output plus `Call wait_for_command to wait for it to finish.`
    - `denied_and_busy_are_explained`: `permission_denied` and `terminal_busy` each produce a sentence naming the cause.
    - `read_files_shows_each_file_with_line_numbers_range_and_failures`; binary content renders as `<binary file, N bytes>`.
    - `edit_result_lists_updated_and_deleted_files_and_flags_user_edits`; `error` variants render `Error: <message>`.
    - `grep_result_lists_paths_and_line_numbers`; `find_files_result_lists_paths`; empty matches render `No matches.`
    - `long_output_is_cut_in_the_middle`: a 100 000-character output renders at most 20 000 characters, keeping the first and last 9 000 with a line `[... N characters omitted ...]`.
- [ ] **Step 2: Run tests.** Expected: fail.
- [ ] **Step 3: Implement**, and route the turn's tool calls through `parse_call` (errors are handled in Task 8; until then an error ends the turn with `finished{internal_error}`).
- [ ] **Step 4: Run tests.** Expected: pass.
- [ ] **Step 5: Commit** `server: tool catalogue for the six core tools`.

### Task 7: OpenAI-compatible provider

**Files:**
- Create: `server/src/provider/openai.rs`, `server/src/provider/openai_tests.rs`
- Modify: `server/src/provider/mod.rs` (`Providers` builds one per `OpenAi` config)

**Interfaces:**
- Consumes: `Provider` trait, chat types, `ProviderConfig`.
- Produces: `pub struct OpenAiProvider; impl OpenAiProvider { pub fn new(config: &ProviderConfig) -> Result<Self, ConfigError> }`.
- Wire: `POST {base_url}/chat/completions` (base URL trimmed of a trailing slash) with `stream: true`, `model` = the provider's model id (without the `<provider>/` prefix), `messages`, and `tools` (omitted when empty) in the chat-completions function-tool format; `Authorization: Bearer <key>` when a key is configured. Connect timeout 15 s; no total timeout; 120 s without any received bytes ends the stream with `Unavailable("no data from <provider> for 120 s")`.
- Stream parsing: SSE `data:` lines, stop at `[DONE]`. `choices[0].delta.content` becomes `TextDelta`. `delta.tool_calls[]` fragments are accumulated by `index` (id and name from the first fragment, `arguments` concatenated) and emitted as `ToolCall` when the stream ends or `finish_reason` arrives; a call with an empty id gets a UUID. `delta.reasoning_content` and unknown fields are ignored. Chunks with empty `choices` (usage) are ignored.
- Error mapping: 401/403 is `InvalidApiKey`; 429 and 5xx and connection failures are `Unavailable(<status or cause>)`; 400 whose body mentions `context` and (`length` or `window` or `token`) is `ContextWindowExceeded`; other statuses are `Other("<status>: <first 300 characters of body>")`. An `error` object inside a 200 stream ends it with `Other`.

- [ ] **Step 1: Write the failing tests** against a local axum test server bound to `127.0.0.1:0`:
  - `text_deltas_are_streamed_in_order`.
  - `tool_call_fragments_are_assembled`: arguments split over three chunks, two tool calls with indexes 0 and 1.
  - `request_carries_model_messages_tools_and_key`: the test server records the body and header; assert `model == "glm-5.3"`, roles `system|user|assistant|tool`, assistant `tool_calls[].function.arguments` is a JSON string, tool message has `tool_call_id`, `tools[0].type == "function"`, `Authorization` present; with no key configured the header is absent; with no tools the `tools` key is absent.
  - `statuses_map_to_errors`: 401, 429, 500, 400 context body, 404.
  - `connection_refused_is_unavailable`.
  - `error_object_in_stream_is_reported`.
  - `ignores_reasoning_and_usage_chunks`.
- [ ] **Step 2: Run tests.** Expected: fail.
- [ ] **Step 3: Implement** with `reqwest` (rustls) and manual SSE line parsing over `bytes_stream()`; a line may be split across network chunks.
- [ ] **Step 4: Run tests.** Expected: pass.
- [ ] **Step 5: Commit** `server: OpenAI-compatible streaming provider`.

### Task 8: The real turn: prompt, budget, errors, cancellation

**Files:**
- Create: `server/src/agent/context.rs`, `server/src/agent/budget.rs`, `*_tests.rs`, `server/prompts/system.md`
- Modify: `server/src/agent/mod.rs`, `server/tests/turn.rs`

**Interfaces:**
- Consumes: Tasks 3 and 5-7.
- Produces:
  ```rust
  /// The system message: the prompt file followed by an "Environment" section.
  pub fn system_message(prompts_dir: Option<&Path>, context: Option<&InputContext>) -> String;
  /// Shrinks `messages` in place to fit; Err when even the minimum does not fit.
  pub fn fit(messages: &mut Vec<ChatMessage>, context_window: u32) -> Result<(), TooLarge>;
  ```
- `system_message`: uses `<prompts_dir>/system.md` when it exists (read on every request, so edits apply at once), otherwise the embedded `server/prompts/system.md`. Appends `## Environment` with, when present: working directory, home, OS and distribution, shell and version, current time, git branch and head, and every `project_rules[].active_rule_files[]` as `### Rules from <file_path>` plus content (notes §6).
- `server/prompts/system.md` (the default; write it in full): role (a coding and terminal assistant working inside the user's terminal through tools), how to work (inspect before changing, prefer `grep`/`find_files`/`read_files` over shell equivalents, one `edit_files` call per coherent change, never claim a command ran without its result), the tool notes from Task 6, and answer style (short, markdown, commands in fenced blocks). At most 60 lines.
- `fit`: tokens are estimated as characters divided by 3. The budget is 80 % of `context_window`. While over budget, replace the content of the oldest `Tool` message not among the last four messages with `[output removed to save space]`; when none are left, drop the oldest non-system messages in whole user-to-user spans, never separating an assistant tool call from its result; if the system message plus the last user span still exceed the budget, return `TooLarge`. (Summarising old history, which the spec asks for, is deferred to the prompts-and-extras plan; this guard keeps requests valid until then.)
- Turn behaviour added here:
  - System message first, then `turn.history`, then `fit`, then the provider chosen by `config.resolve_model(turn.wire_model)`. A `Message.model_used{model_id, model_display_name}` is sent with the first output so the block shows the model.
  - `ProviderError` mapping: `InvalidApiKey` to `finished{invalid_api_key{provider, model_name}}`; `Unavailable` to `finished{llm_unavailable}` preceded by an agent text message `Could not reach <provider>: <cause>`; `ContextWindowExceeded` and `TooLarge` to `finished{context_window_exceeded}`; `Other` and a missing API-key variable to `finished{internal_error{message}}`. If text was already streamed, the error still ends the stream in-band.
  - Tool-call repair: when `parse_call` fails, nothing of that provider round is sent to the terminal except text already streamed; the assistant tool calls and a `Tool` message with the error text are appended and the provider is called again, at most two extra rounds; after that `finished{internal_error{"The model kept producing invalid tool calls: <last error>"}}`.
  - On a first request, after the stream ends, `update_task_description` is sent with the first 60 characters of the user query (first line only) so the conversation has a title.
  - When the response body is dropped, the turn task ends and the provider stream is dropped.

- [ ] **Step 1: Write the failing tests.**
  - `context_tests.rs`: `environment_lists_present_fields_only`; `project_rules_are_included`; `prompt_file_overrides_the_embedded_default` (tempdir); `default_prompt_mentions_every_tool_name`.
  - `budget_tests.rs`: `under_budget_is_untouched`; `oldest_tool_outputs_go_first`; `tool_calls_and_results_are_dropped_together`; `too_large_when_the_last_turn_alone_exceeds_the_budget`; `system_message_is_never_removed`.
  - `tests/turn.rs` with a test `Provider` whose script is set per test:
    - `provider_failure_is_reported_in_band`: `Unavailable("connection refused")` gives status 200, `init`, a text message containing `Could not reach` and the provider name, `finished{llm_unavailable}`. `InvalidApiKey` gives `finished{invalid_api_key}` with provider and model names.
    - `bad_tool_arguments_are_repaired_without_reaching_the_terminal`: first round returns a call with invalid JSON, second a valid `grep`; the terminal sees exactly one tool call (the `grep`); the provider's second request contains a `Tool` message starting `Arguments were not valid JSON`. Three bad rounds give `finished{internal_error}`.
    - `dropping_the_response_cancels_the_provider_stream`: a provider stream that sets a flag in `Drop`; read the first event, drop the body, assert the flag within one second.
    - `system_message_and_history_reach_the_provider`: the recorded `ChatRequest` starts with `System`, contains the echoed history, and `model` is the provider-side id; `tools` names follow `supported_tools`.
    - `first_request_sets_a_title`; `model_used_is_announced`.
    - `tools_missing_from_supported_tools_are_not_offered`: with `supported_tools` lacking `READ_FILES` and `APPLY_FILE_DIFFS` (a plain SSH session), the provider request has neither `read_files` nor `edit_files`.
- [ ] **Step 2: Run tests.** Expected: fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run tests.** Expected: pass, including all earlier tests.
- [ ] **Step 5: Commit** `server: system prompt, context guard, in-band errors and tool-call repair`.

### Task 9: Client patch 0008: model list and offline detection

**Files:**
- Modify (in `upstream/`, branch `local`): `app/src/auth/auth_manager.rs` (`start_local_session`), `crates/warpui/src/windowing/winit/linux/zbus/network_status.rs`, plus a test file next to the latter
- Modify: `patches/` (export), `packaging/warp-local/PKGBUILD` (`check()`), `docs/audit/server-endpoints.md`

**Interfaces:**
- Produces: the terminal sends `GetFeatureModelChoices` once per start when a server is configured (notes §7, addendum 1), and treats NetworkManager states 50, 60 and 70 as online (addendum 3: with only state 70 accepted, a machine without internet access refuses prompts even though its server is on the LAN or on localhost).

- [ ] **Step 1: Write the failing test** `connected_states` next to `network_status.rs`: `is_connected(70)`, `is_connected(60)`, `is_connected(50)` are true; `is_connected(40)`, `is_connected(20)`, `is_connected(0)` are false.
- [ ] **Step 2: Run** `scripts/in-container.sh bash -c 'cd /work/upstream && cargo test -p warpui connected_states'`. Expected: fail, `is_connected` missing.
- [ ] **Step 3: Implement** `fn is_connected(state: u32) -> bool { state >= 50 }` and use it in `watch_network_status_changed_internal`. In `start_local_session` add `LLMPreferences::handle(ctx).update(ctx, |prefs, ctx| prefs.refresh_available_models(&ResolvedTeamScope::teamless(), ctx));` (import `ResolvedTeamScope` as `app/src/ai/llms.rs` does).
- [ ] **Step 4: Run the test.** Expected: pass. Commit in `upstream/` with message `Fetch the model list from the user's server and count LAN connectivity as online`, run `scripts/export-patches.sh`, add the `warpui` test to the PKGBUILD `check()`.
- [ ] **Step 5: Rebuild** `scripts/in-container.sh scripts/build-warp.sh skip_login`. Expected: `Finished`.
- [ ] **Step 6: Verify on the wire.** Run the terminal headless for 60 s against the server from Task 8 started with a two-model scripted config (`WARP_SERVER_ROOT_URL=http://127.0.0.1:8787`); the server log shows no `unhandled ... operation=GetFeatureModelChoices` and the terminal log has no `Failed to fetch LLMs from server`. Record the observed operations in `docs/audit/server-endpoints.md`.
- [ ] **Step 7: Commit** `Add patch 0008: model list fetch and LAN connectivity`.

### Task 10: End to end on the OpenAI-compatible path

**Files:**
- Create: `tools/mockllm/mockllm.py`, `tools/mockllm/test_mockllm.py`
- Modify: `scripts/e2e-agent.sh` (optional mock provider), `docs/research/agent-protocol-notes.md`

**Interfaces:**
- `mockllm.make_server(host, port, script_path, log_path)`: serves `POST /v1/chat/completions` with streaming chunks. The script is a JSON list of rounds; round *n* answers the *n*-th request; each round is `{"text": "...", "tool_calls": [{"name": "...", "arguments": {...}}]}`; text is streamed in three-character chunks and tool-call arguments in two fragments. Each request is appended to `log_path` as one JSON line (`model`, roles, tool names, last message content). Requests beyond the script get `{"text": "script exhausted"}`.
- `scripts/e2e-agent.sh` gains `MOCKLLM_SCRIPT=<path>`: when set, starts the mock on `127.0.0.1:8899` before the server.

- [ ] **Step 1: Write the failing tests** `test_mockllm.py` (same style as `tools/logstub/test_logstub.py`): `streams_text_in_chunks_then_done`, `tool_call_arguments_arrive_in_fragments`, `rounds_advance_per_request`, `requests_are_logged`. Run `python3 -m unittest tools/mockllm/test_mockllm.py`. Expected: fail, module missing.
- [ ] **Step 2: Implement `mockllm.py`.** Expected: 4 tests pass.
- [ ] **Step 3: Core loop.** Config with one `openai` provider at `http://127.0.0.1:8899/v1` and models `mock/alpha`, `mock/beta`. Script: round 1 text plus `run_shell_command {"command":"echo warp-local-proof","is_read_only":true,"is_risky":false}`, round 2 text `Done.`. Run `e2e-agent.sh`. Expected: exit 0 with the same log sequence as Task 4; the mock's log shows request 2 containing a `tool` message with `warp-local-proof`.
- [ ] **Step 4: Each remaining tool once.** One script per tool, each asserting on the mock's log that the following request carries the rendered result: `read_files` of `/etc/hostname` (content present); `find_files` for `*.conf` in `/etc` (at least one path); `grep` for `root` in `/etc/passwd` (path and a line number); `edit_files` creating `/tmp/warp-home/proof.txt` with content `proof` (the file exists afterwards with that content); and `run_shell_command` `sleep 5; echo late` followed by `wait_for_command` with the `command_id` from the snapshot (the second result contains `late`; this settles U1: read the screenshot and note how the block looks). Approvals use the key found in Task 4. Fix the server where a result does not match Task 6's rendering, with a test.
- [ ] **Step 5: Model picker.** Start the terminal against the mock config, open the model picker in the agent input (screenshot `picker.png`): both `alpha` and `beta` display names are listed. Select the second, send a prompt, and check the mock log's `model`. If the choice does not reach the request, record in `docs/server.md` that until the Drive plan the model is chosen with `default_model` in the server config, and keep the picker listing (notes addendum 2).
- [ ] **Step 6: Provider down.** Stop the mock, send a prompt. Expected: the block shows `Could not reach mock:` once and `server.log` has exactly one `agent_request` for it.
- [ ] **Step 7: Commit** `End-to-end checks on the OpenAI-compatible path`.

### Task 11: Package, service and documentation

**Files:**
- Create: `packaging/warp-local-server/PKGBUILD`, `packaging/warp-local-server/warp-local-server.service`, `scripts/make-server-package.sh`, `docs/server.md`
- Modify: `.gitignore`

**Interfaces:**
- Package `warp-local-server`: `/usr/bin/warp-local-server`, `/usr/lib/systemd/user/warp-local-server.service`, `/usr/share/doc/warp-local-server/config.example.toml`, `/usr/share/doc/warp-local-server/system.md` (the default prompt, for copying), license `AGPL-3.0-only` (it links the terminal's protocol crate; check that crate's license file and state it). The PKGBUILD copies `server/` from the repository as a local source (`scripts/make-server-package.sh` stages it), builds with `cargo build --release --locked`, and runs `cargo test --locked` in `check()`.
- Unit: `Type=simple`, `ExecStart=/usr/bin/warp-local-server`, `EnvironmentFile=-%h/.config/warp-local-server/env` (provider keys), `Restart=on-failure`, `NoNewPrivileges=yes`, `WantedBy=default.target`.

- [ ] **Step 1: Write the PKGBUILD, unit and `make-server-package.sh`.**
- [ ] **Step 2: Build and install** in the container: `scripts/in-container.sh scripts/make-server-package.sh`, then `pacman -U`. Expected: package builds, `check()` passes, `namcap` reports no errors, `warp-local-server --check-config --config /usr/share/doc/warp-local-server/config.example.toml` prints `config ok`.
- [ ] **Step 3: Installed-binary check.** Run Task 10 step 3 with `WARP_BIN=/usr/bin/warp-local` and the installed server binary. Expected: exit 0.
- [ ] **Step 4: Write `docs/server.md`:** install both packages; create `~/.config/warp-local-server/config.toml` from the example; put `MELIOUS_API_KEY=...` in `~/.config/warp-local-server/env` (mode 600); `systemctl --user enable --now warp-local-server`; point the terminal at it with `--server-root-url http://127.0.0.1:8787` in `~/.config/warp-local-flags.conf`; LAN use (listen address, token in the server config and `WARP_LOCAL_TOKEN` in `~/.config/warp-local.env`, lingering); editing the prompt (`prompts_dir`); what is not there yet (Drive, MCP tools, suggestions, block titles, Claude Code, history summarising); and a "first real run" checklist the owner follows with a real Melious key: `--check-config`, one prompt, one command, one file edit, and where the logs are (`journalctl --user -u warp-local-server`).
- [ ] **Step 5: Commit** `Package the companion server with a systemd user unit and setup guide`.
