# Agent "extras": what the terminal asks for beyond the core agent turn

Source-reading notes for the plan that adds the agent extras (Drive content in
the agent, suggestions, titles, compaction, usage display, side AI calls).
Nothing was built or run for this note; the only "observed" facts come from
earlier run logs under `build/` (section 7).

**Citation conventions.**

- `app/...`, `crates/...`: relative to `upstream/` (nested clone, branch
  `local`, HEAD `7eaab0e`, patches 0001-0010 applied).
- `server/...`, `docs/...`, `build/...`: relative to the repository root.
- `request.proto:N`, `response.proto:N`, `task.proto:N`,
  `input_context.proto:N`, `attachment.proto:N`, `file_content.proto:N`,
  `citations.proto:N`, `suggestions.proto:N`, `skill.proto:N`: the
  multi-agent protocol at the pinned revision
  (`Cargo.toml:358`, `warp-proto-apis` rev `c70916a`), read from the build
  container's cargo checkout
  `/cargo/git/checkouts/warp-proto-apis-2098b3a955068931/c70916a/apis/multi_agent/v1/`.
- Flag states ("ON"/"off"/"DISABLED") were computed for the build's feature
  set `default,release_bundle,gui,nld_classifier_v2,skip_login`
  (`scripts/build-warp.sh:4`, plus `skip_login` from the packaging): cargo
  features expanded through `app/Cargo.toml` `[features]`, mapped to flags by
  `app/src/features.rs`, plus `RELEASE_FLAGS`
  (`crates/warp_features/src/lib.rs:1125-1141`), minus
  `LOCAL_BUILD_DISABLED_FLAGS` (`crates/warp_features/src/lib.rs:1146-1207`).
  "DISABLED" means forced off by that list.

**Already established elsewhere; cited, not repeated here.**

- Agent transport, event sequences, echo rule, history conversion, core
  tools, `InputContext` field table: `docs/research/agent-protocol-notes.md`
  (§1-§6; §6 is the context field table).
- Model list (`GetFeatureModelChoices`), gating, quota, startup operations:
  `docs/research/agent-protocol-notes.md` §7-§8 and
  `docs/research/graphql-notes.md` §A, §B.
- GraphQL during AI use, codebase indexing operations, conversation list:
  `docs/research/graphql-notes.md` §B5 (B5.6 profiles, B5.7 indexing,
  B5.9 conversation list, B5.10 adjacent AI operations).
- The two JSON helper endpoints and the other `/ai/*` REST paths, with full
  request and response structs: `docs/research/graphql-notes.md` §D
  (D.1 next command, D.2 prompt suggestions, D.3 inventory, D.4 block title
  and `predict_am_queries`).
- Generic string object formats (rules, profiles, MCP servers, env vars,
  preferences): `docs/research/drive-object-operations.md` §9.

---

## 0. Summary table

"Server today" = what `server/` answers now (routes `server/src/http.rs:114-133`,
canned GraphQL `server/src/graphql.rs:13-35`, Drive operations
`server/src/drive/ops.rs`). Anything else is a 404 plus an `unhandled` log line
(`server/src/http.rs:424-441`).

| Feature | How the client asks | Gated by | Login-free state | Server today | Recommendation |
|---|---|---|---|---|---|
| Project rules (`WARP.md`, `AGENTS.md` in the tree) | **Inline**: `Request.input.context.project_rules[].active_rule_files[]{file_path, content}` (§1.2) | setting none (always) | ON | Read: appended to the system message (`server/src/agent/context.rs:73-82`) | Done. Optionally list `additional_rule_file_paths` |
| Global file rules (`~/.agents/AGENTS.md`) | **Inline**, same field, merged ahead of project rules (§1.2) | none | ON | Read (same code) | Done |
| Drive "Rules" (`JsonAIFact`) | **Not sent.** Only `Request.settings.rules_enabled` (bool). The server is expected to look the user's rules up itself (no ids sent) and may cite them (§1.3) | setting `agents.knowledge.rules_enabled` (default true) | ON | Ignored; rules never reach the model | **Implement**: when `rules_enabled`, read all live `JsonAIFact` objects from the server's own Drive store into the system message |
| `@rule:`/`@workflow:`/`@notebook:` references | **Inline**: `UserQuery.referenced_attachments["<rule:UID>"] = Attachment.drive_object{uid, payload}` (§1.4) | none | ON | Echoed into history but **not rendered** for the model (`server/src/agent/history.rs:229-241`) | **Implement** (render attachments) |
| Agent / execution profile | **Partly inline as derived settings**: `model_config.base/cli_agent/computer_use_agent`, `base_model_context_window_limit`, `web_search_enabled`; permissions enforced client-side; no profile id or object sent (§1.5) | `FileBackedExecutionProfiles` ON | ON | Reads `model_config.base` only (`history.rs:74-77`) | Honour `base_model_context_window_limit`; ignore the rest |
| MCP servers | **Inline**: `Request.mcp_context.servers[]{id, name, description, tools[]{name, description, input_schema}, resources[]}`; the client runs the servers (§1.6) | `MCPGroupedServerContext` ON; `FileBasedMcp` ON | ON | Ignored; no MCP tool offered | **Implement**: offer each tool, emit `call_mcp_tool{name, args, server_id}` |
| Saved prompts (Drive "Prompts") | Not a request field: inserted into the input box, sent as an ordinary `user_query` (§1.7) | none | ON | Works as plain text | Nothing to do |
| Drive environment variables | **Not sent** (only a citation type `WARP_DRIVE_ENV_VAR` exists) (§1.7) | `warp_drive_context_enabled` | ON (setting) | Ignored | Leave off (or Drive-context retrieval later) |
| Selected text, attached/auto-attached blocks, images | **Inline** in `InputContext` (`selected_text`, `executed_shell_commands`, `images`) (§1.1) | `AgentViewBlockContext` ON | ON | **Ignored** (`context.rs:47-85` reads none of them) | **Implement** (render into the user turn; images only for `vision` models) |
| `@file` attachments | **Inline but path only**: `referenced_attachments[name] = file_path_reference{file_path}` (§1.4) | none | ON | Ignored | Implement: mention the path so the model calls `read_files` |
| Skills list, LSP servers | Inline: `updated_skills_context`, `updated_lsp_servers_context` | `ListSkills` ON | ON | Ignored; `invoke_skill` input answered "unsupported" | Later |
| Next-command ghost text | `POST /ai/generate_input_suggestions` JSON, after a user block finishes (§2) | setting `intelligent_autosuggestions` (default true); prefix variant `PartialNextCommandSuggestions` off | zero-state path ON | Neutral 200 (`server/src/helpers.rs:6-9`) | **Implement** (cheap one-shot completion) |
| Agent-prompt suggestion after a command | `POST /ai/generate_am_query_suggestions` JSON (§4.1) | setting `prompt_suggestions` (default true); `PromptSuggestionsViaMAA` off | ON (legacy path) | Neutral 200 `{"id":"","suggestion":null}` (`helpers.rs:11-14`) | **Implement** `simple` only; never `coding` until §4.2 is supported |
| Passive code diff (after a "coding" prompt suggestion) | `/ai/multi-agent` with `input.auto_code_diff_query{query}` + `context.files` (§4.2) | `prompt_suggestions` + `code_suggestions` settings | ON but unreachable while the server never returns `coding` | `unsupported_input` error (`server/src/agent/mod.rs:337-345`) | Leave off |
| Unit-test suggestion after `git commit` | `/ai/passive-suggestions` with `generate_passive_suggestions{attachments:[plain_text], command_run}` (§4.3) | `code_suggestions` setting (default true) | ON | `init` + `finished{done}` (`mod.rs:59-76`) | Leave off (or implement as `suggest_prompt.inline_query_banner`) |
| MAA prompt suggestions | `/ai/passive-suggestions` with `shell_command_completed` / `agent_response_completed` trigger (§4.4) | `PromptSuggestionsViaMAA` | **off** | same | Leave off (needs client patch) |
| In-turn `suggest_prompt` chip | Server-emitted tool call in a normal turn (§4.5) | `PromptSuggestionsViaMAA` for chips | chips off | Never emitted | Do not emit |
| Suggested rules / prompts | Server-emitted `ClientAction.show_suggestions{rules[], workflows[]}`; client echoes them in `Request.existing_suggestions` (§4.6) | `SuggestedRules` ON, setting `rule_suggestions` (default true) | ON | Never emitted; `existing_suggestions` ignored | Later (optional) |
| Conversation title | Server-emitted `update_task_description{task_id, description}` (§3.1) | none | ON | First line of the first user message, 60 chars (`mod.rs:262-268`, `:288-295`) | Optional: LLM-generated title |
| Tab title (agent tab) | Derived from the conversation title or latest prompt; no call (§3.2) | tab setting | ON | n/a | Nothing |
| Rename conversation | `POST /api/v1/agent/conversations/{id}/rename` `{"title"}` → `{"title"}` (§3.3) | none found | ON (`/rename-conversation`, list menu) | **404 → error toast, rename reverted** | **Implement** (echo the title) |
| Shared-block title | `POST /ai/generate_block_title` `{command, output}` → `{title}` (§3.4) | `SharedBlockTitleGeneration` ON | reachable via block "Share" menu (UNKNOWN 1) | 404 (silent) | Leave off |
| `/compact` summarisation | `/ai/multi-agent` with `input.summarize_conversation{prompt}` (§5.2) | `SummarizationConversationCommand` ON | ON | `unsupported_input` error | **Implement** |
| Context-window indicator | `StreamFinished.conversation_usage_metadata.context_window_usage` (§5.3) | `ContextWindowUsageV2` ON | ON | Never sent (shows 100 % remaining) | **Implement** |
| Usage footer (tokens, tools) | Same message: `*_token_usage`, `tool_usage_metadata`, `context_window_segments` (§5.3) | `ContextWindowUsageBreakdown` ON | ON | Never sent | Implement token rows (cheap) |
| `#` AI command search | GraphQL mutation `GenerateCommands` (§6.1) | `is_any_ai_enabled` + input setting `enable_ai_command_search_hash_trigger` (default true) | ON | **404** (unhandled) | **Implement** |
| Workflow "autofill" | GraphQL `GenerateMetadataForCommand` (§6.2) | none found | reachable from the Drive workflow editor (UNKNOWN 2) | 404 | Implement (cheap) |
| Commit message / PR text | `POST /ai/generate_code_review_content` (§6.3) | `GitOperationsInCodeReview` ON, setting default true | ON | 404 → warn, manual fallback | Implement (cheap) |
| Voice input | `POST /ai/transcribe` `{provider:"wispr", audio:<base64 WAV>, language?}` → `{text}` (§6.4) | cargo `voice_input` via `gui`; setting default true | ON | 404 → error toast | Implement only with a configured transcription provider |
| Codebase indexing / `search_codebase` | 7 GraphQL operations (graphql-notes B5.7); `codebases[]` context needs `CrossRepoContext` (off) | `auto_indexing_enabled` default false | manual only | 404 | Leave off |
| Model list per feature | `GetFeatureModelChoices` (once per start, patch 0008); request carries `base`, `cli_agent`, `computer_use_agent` (§6.6) | none | ON | Answered; same list for all 5 categories | Done |
| AI credit availability | GraphQL `GetAICreditAvailability` | after metadata / key changes | ON | Answered (`graphql.rs:26-30`) | Done |
| AI-mode query autocompletion | `POST /ai/predict_am_queries` | `PredictAMQueries` | **off** | n/a | Leave off |
| Legacy Warp AI panel | GraphQL `GenerateDialogue` | `AgentMode` ON reroutes "Ask Warp AI" to the agent (§6.5) | unreachable from block menu | n/a | Leave off |

---

## 1. How Drive content and local context reach the agent

### 1.1 What one agent request carries today

The request is built in `app/src/ai/agent/api/impl.rs:66-151` from
`RequestParams` (`app/src/ai/agent/api.rs:138-191`, filled at
`api.rs:258-462`). Transport and the full field list of `Settings` are in
`agent-protocol-notes.md` §1, §5, §6. The pieces that matter for the extras:

| Request field | Filled from | Citation |
|---|---|---|
| `task_context.tasks` | the conversation's server-authored tasks (whole history, every request) | `impl.rs:67-69`; agent-protocol-notes §4 |
| `input.context` (`InputContext`) | context of the **last** input that has one | `app/src/ai/agent/api/convert_to.rs:64-68`, `:787-933` |
| `input.user_inputs.inputs[].user_query.referenced_attachments` | `<block:…>`, `<workflow:…>`, `<notebook:…>`, `<rule:…>`, `<plan:…>`, `<change:…>` tokens in the query, plus attached files | `app/src/ai/blocklist/controller/input_context.rs:153-269`; `controller.rs:4780-4800` |
| `settings.model_config` | `base`, `cli_agent`, `computer_use_agent`, `base_model_context_window_limit`; **`coding` and `planning` never set** | `impl.rs:72-78`; `api.rs:151-152` (`#[allow(unused)] coding_model`) |
| `settings.rules_enabled` | `AISettings::is_memory_enabled` = any-AI && setting `memory_enabled` (toml `agents.knowledge.rules_enabled`, default true) | `impl.rs:79`; `api.rs:269`; `app/src/settings/ai.rs:1694-1703`, `:2418-2420` |
| `settings.warp_drive_context_enabled` | setting `agents.knowledge.warp_drive_context_enabled` (default true) | `impl.rs:80`; `settings/ai.rs:1705-1714`, `:2422-2424` |
| `settings.planning_enabled` | always `true` | `api.rs:450` |
| `settings.web_search_enabled` | active profile permission | `api.rs:386-387` |
| `settings.autonomy_level` / `isolation_level` | `AppExecutionMode` (CLI/autonomous, sandbox), **not** the profile | `api.rs:374-384` |
| `settings.supports_suggest_prompt` | always `true` | `impl.rs:93` |
| `settings.supports_summarization_via_message_replacement` | flag `SummarizationViaMessageReplacement` (**off**) | `impl.rs:105-106` |
| `settings.custom_model_providers`, `custom_model_routers`, `api_keys` | client-side BYO endpoints / routers / keys (BYO keys forced off by `SoloUserByok` DISABLED; custom endpoints on) | `api.rs:348-372`; agent-protocol-notes addendum 1 |
| `metadata.conversation_id` | server's id from the first `StreamInit` | `impl.rs:125-129` |
| `metadata.logging` | `entrypoint`, `is_auto_resume_after_error` | `impl.rs:28-53` |
| `existing_suggestions` | suggestions the server sent earlier in the conversation (§4.6) | `impl.rs:147-149`; `app/src/ai/agent/conversation.rs:2563-2572` |
| `mcp_context` | running MCP servers and their tools (§1.6) | `impl.rs:150`; `api.rs:273-347` |

Secret redaction may rewrite inputs before sending (`impl.rs:56-58`).

**`InputContext` contents** (proto `input_context.proto:18-36`; converter
`convert_to.rs:787-933`; producers below):

| Field | When populated | Producer |
|---|---|---|
| `directory{pwd, home, pwd_file_symbols_indexed}` | always | `app/src/ai/blocklist/context_model.rs:374-378` |
| `git{head, branch}` | when the active block knows a branch | `context_model.rs:380-394` |
| `git.repository{name, owner, host}`, `git.pull_request{number, state, base_branch, url}` | when origin remote / PR are known | `context_model.rs:396-402`; `convert_to.rs:877-909` |
| `project_rules[]` | when rules apply to the cwd (§1.2) | `context_model.rs:368-369`, `:404-422` |
| `executed_shell_commands[]` (deprecated position) | **user queries only**: manually attached blocks, plus auto-attached agent-view blocks (`is_auto_attached = true`) when `AgentViewBlockContext` (ON) | `context_model.rs:426-444`; `convert_to.rs:791-795`; message `attachment.proto:33-46` |
| `selected_text[]{text}` | user queries only, when text was selected / "Ask Warp AI" on a selection | `context_model.rs:446-449`; `app/src/terminal/view.rs:20384-20398` |
| `current_time` | always | `input_context.rs:64-66` |
| `shell{name, version}`, `operating_system{platform, distribution}` | when the session has an execution environment | `input_context.rs:68-70`; `convert_to.rs:812-825` |
| `codebases[]{name, path}` | only with `FullSourceCodeEmbedding` (ON) **and** `CrossRepoContext` (**off**): never sent | `input_context.rs:72-81` |
| `updated_skills_context` | `ListSkills` (ON), only when the skill list changed | `input_context.rs:83-95` |
| `images[]{data, mime_type}` | images attached to the prompt | `controller.rs:4729-4745` |
| `files[]{content: FileContent}` | passive code-diff requests only (§4.2) | `controller.rs:3098-3116` |
| `updated_lsp_servers_context` | declared in proto (`input_context.proto:28-29`); no producer found in `convert_to.rs` | — |

There is **no** field for memories, Drive rules, open editor files or the
codebase index status other than `pwd_file_symbols_indexed`.
`Message.fetched_memories` (`task.proto:340-343`, `:429-449`) is
server-authored: Warp's server retrieves memories itself.

**What `server/src/agent/context.rs` uses, and what it drops.** The system
message is the prompt file plus an "Environment" list
(`server/src/agent/context.rs:16-23`, `:47-85`). The context is the request's
`input.context` or, failing that, the newest one stored on a history message
(`server/src/agent/history.rs:97-101`, `:122-129`).

| Used | Sent but ignored |
|---|---|
| `directory.pwd`, `directory.home` (`context.rs:49-52`) | `directory.pwd_file_symbols_indexed` |
| `operating_system.platform/distribution` (`:53-58`) | `git.repository`, `git.pull_request` |
| `shell.name/version` (`:59-61`) | `selected_text[]` |
| `current_time` (`:62-64`) | `executed_shell_commands[]` (attached and auto-attached blocks) |
| `git.branch`, `git.head` (`:65-68`) | `images[]`, `files[]` |
| `project_rules[].active_rule_files[].{file_path, content}` (`:76-83`) | `project_rules[].root_path`, `additional_rule_file_paths[]` |
| | `updated_skills_context`, `updated_lsp_servers_context`, `codebases[]` (never sent anyway) |
| | `UserQuery.referenced_attachments` (echoed by `history.rs:206-220`, not rendered by `push_chat_message`, `history.rs:229-241`) |
| | `UserQuery.mode` (plan / orchestrate), `intended_agent` |
| | `settings.rules_enabled`, `warp_drive_context_enabled`, `web_search_enabled`, `autonomy_level`, `model_config.base_model_context_window_limit`, `cli_agent`, `computer_use_agent` |
| | `mcp_context` (whole) |
| | `existing_suggestions` |

Consequence worth fixing first: a query such as `explain <block:42>` reaches
the model as the literal text `<block:42>` with no block content, and an
attached file reaches it as nothing at all.

### 1.2 Rules from files: inline

- The client indexes `WARP.md` and `AGENTS.md` per directory
  (`crates/repo_metadata/src/standing_queries.rs:22`; precedence "global >
  project WARP.md > project AGENTS.md",
  `crates/ai/src/project_context/model.rs:580-590`).
- Global rule files: `~/.agents/AGENTS.md` only
  (`crates/ai/src/project_context/global_rules.rs:18-45`). They are merged in
  front of the project rules and sent in the **same** `ProjectRules` entry;
  `root_path` falls back to the global file's parent when there is no project
  (`model.rs:591-627`).
- `context_model.rs:404-422` packs each rule as `FileContent{file_path,
  content}` (`file_content.proto:19-23`). `additional_rule_file_paths` lists
  rule files in subdirectories that are "available to be retrieved"
  (`input_context.proto:88-94`), not their content.
- `CLAUDE.md`, `.cursorrules`, `GEMINI.md` are only offered for import by
  `/init` (`app/src/terminal/view/init_project/mod.rs:49-55`); they are not
  sent as rules.

Populated example (decoded protobuf, field names as in the proto):

```
input.context.project_rules: [
  { root_path: "/home/u/proj",
    active_rule_files: [
      { file_path: "/home/u/.agents/AGENTS.md", content: "Always answer in English." },
      { file_path: "/home/u/proj/WARP.md",      content: "Use cargo nextest." } ],
    additional_rule_file_paths: ["/home/u/proj/crates/x/AGENTS.md"] } ]
```

### 1.3 Drive "Rules" (`JsonAIFact`): not sent; server looks them up

- Drive rules are generic string objects of format `JsonAIFact`, model
  `{"memory":{"name":..,"content":..,"is_autogenerated":false,"suggested_logging_id":null}}`
  (`crates/cloud_object_models/src/ai_fact.rs:11-49`;
  `docs/research/drive-object-operations.md` §9 table).
- No code in the request path reads them: `input_context.rs` and
  `convert_to.rs` mention `AIFact` only for the explicit `<rule:UID>`
  reference (`input_context.rs:218-223`, `:337-355`). The only signal is
  `settings.rules_enabled` (`impl.rs:79`), described as "Whether the agent
  uses your saved rules during requests" (`settings/ai.rs:1701-1702`).
- Warp's server therefore fetched the user's rules itself, by user, and
  reports use through citations: `Citation{document_id, document_type}` with
  `RULE = 3` (`citations.proto:11-27`), mapped by the client to
  `AIAgentCitation::WarpDriveObject{uid}` (`crates/ai/src/agent/citation.rs:55-68`)
  and shown as footer chips that open the Drive object
  (`app/src/ai/blocklist/block.rs:2248-2254`;
  `app/src/ai/blocklist/block/view_impl.rs:653`).
- For this server: the Drive store already holds the objects
  (`server/src/drive/`). When `rules_enabled` is true, load every
  non-trashed `JsonAIFact` object of the user and add its `content` (and
  `name`) to the system message; attach `Message.citations` with
  `document_type = RULE`, `document_id = <object uid>` to the agent text to
  get the chips. The uid format is the Drive server id
  (`drive-object-operations.md` §6).

### 1.4 Drive objects and files referenced in the query: inline

`parse_context_attachments` (`input_context.rs:153-269`) builds
`UserQuery.referenced_attachments` (`request.proto:78`), keyed by the literal
token that stays in the query text:

| Token in query | Attachment (`attachment.proto:18-29`) |
|---|---|
| `<block:ID>` | `executed_shell_command{command, output, exit_code, …}` (`input_context.rs:161-173`, `:273-311`) |
| `<workflow:UID>` | `drive_object{uid, workflow{name, description, command}}` (`:217-235`, `:321-330`) |
| `<notebook:UID>` | `drive_object{uid, notebook{title, content}}` (`:331-336`) |
| `<rule:UID>` | `drive_object{uid, generic_string_object{payload: <AIFact JSON>, object_type: "JsonAIFact"}}` (`:337-355`; `attachment.proto:155-159`) |
| `<plan:ID>` | `document_content{document_id, content}` (`:184-216`) |
| `<change:file:a-b>` | `diff_hunk` / `diff_set` (`:241-251`) |
| attached file | key = file name, `file_path_reference{file_path}` only (`controller.rs:4780-4800`) |

`payload` is `None` (no `object_payload`) when the client cannot find the
object locally (`input_context.rs:227-235`).

Example:

```
user_query { query: "summarise <notebook:Nb1xyz>",
  referenced_attachments: { "<notebook:Nb1xyz>": { drive_object: {
      uid: "Nb1xyz", notebook: { title: "Deploy", content: "# Deploy\n..." } } } } }
```

### 1.5 Agent / execution profiles: derived settings only

- Profiles live in the settings file in this build (`FileBackedExecutionProfiles`
  ON; graphql-notes B5.6). Fields:
  `crates/cloud_object_models/src/ai_execution_profile.rs:354-391`
  (permissions, allow/deny lists, `base_model`, `coding_model`,
  `cli_agent_model`, `computer_use_model`, `context_window_limit`,
  `autosync_plans_to_warp_drive`, `web_search_enabled`).
- What reaches the server: the selected base model id
  (`model_config.base`, via `LLMPreferences::get_active_base_model`,
  `app/src/ai/llms.rs:909`), `cli_agent` (`llms.rs:1163`),
  `computer_use_agent` (`llms.rs:1237`), the clamped context window limit
  (`api.rs:428-431` → `impl.rs:76`), `web_search_enabled` (`api.rs:386-387`).
  No profile id, name or object.
- Not sent: `coding_model` (`api.rs:151-152`), any planning model
  (`ModelConfig.planning` is deprecated, `request.proto:552-553`, and never
  set), permissions (enforced client-side, agent-protocol-notes §6 "Not in
  the request"). Autonomy is `SUPERVISED` for every interactive session
  (`api.rs:374-378`).
- The server should honour `base_model_context_window_limit` (0 = model
  default) in `server/src/agent/budget.rs:29` and can ignore the rest.

### 1.6 MCP servers: inline tool catalogue, client executes

- Built at `api.rs:273-347`. With `MCPGroupedServerContext` (ON) the client
  sends `mcp_context.servers[]` (`request.proto:701-750`): active templatable
  (Drive-synced) servers, file-based servers in scope of the cwd
  (`FileBasedMcp` ON), CLI-spawned and built-in servers. Each entry:
  `id` (= installation id), `name`, `description`, `identity` (from a
  well-known `warp_id`), `tools[]{name, description, input_schema: Struct}`,
  `resources[]{uri, name, description, mime_type}`
  (`convert_to.rs:1043-1101`). `mcp_context` is absent when no server runs
  (`api.rs:314-323`).
- The Drive objects (`JsonMCPServer`, `JsonTemplatableMCPServer`) never need
  to be read by the server: the client starts the processes.
- The server answers with tool calls `call_mcp_tool{name, args: Struct,
  server_id}` or `read_mcp_resource{uri, server_id}` (`task.proto:864-894`;
  `server_id` must equal the request's `MCPServer.id`). `CALL_MCP_TOOL` and
  `READ_MCP_RESOURCE` are always in `supported_tools`
  (agent-protocol-notes §5). Results come back as `call_mcp_tool` /
  `read_mcp_resource` tool results (`request.proto:199-200`).
- Client permission: `mcp_permissions`, `mcp_allowlist`, `mcp_denylist` in
  the profile (`ai_execution_profile.rs:362`, `:375-376`).
- Server today: its tool catalogue has six core tools only
  (`server/src/agent/tools.rs:32-37`), so MCP tools are invisible to the
  model.

### 1.7 Saved prompts, environment variables, other Drive content

- **Saved prompts** are `Workflow` objects of type agent mode ("Prompt",
  `app/src/workflows/mod.rs:220-225`; drive-object-operations §9 last
  paragraph). Running one fills the input box
  (`app/src/workspace/view.rs:18256-18265`); the server sees an ordinary
  `user_query`.
- **Environment variables** (`JsonEnvVarCollection`) are applied to shell
  sessions by the client (`app/src/env_vars/mod.rs:166`); no request field
  carries them and the at-reference regex has no env-var kind
  (`input_context.rs:39`). The protocol only has the citation type
  `WARP_DRIVE_ENV_VAR = 2` (`citations.proto:14`), i.e. Warp's server could
  retrieve them under `warp_drive_context_enabled`.
- **Workflows and notebooks in general** (not referenced): same story, only
  `warp_drive_context_enabled` and citation types `WARP_DRIVE_WORKFLOW`,
  `WARP_DRIVE_NOTEBOOK` (`citations.proto:12-13`). Implementing Drive
  retrieval is optional; the server owns the store, so it can.

---

## 2. Input suggestions (next command, AI autosuggestion)

Full shapes, error behaviour and gates: graphql-notes §D.1. Summary and the
UI side:

- **Call**: `POST {root}/ai/generate_input_suggestions`, JSON
  `{context_messages[], history_context, system_context?, rejected_suggestions[], prefix, block_context?, previous_result?}`;
  response `{commands[], ai_queries[{query, context_block_ids[]}], most_likely_action}`,
  all three required (graphql-notes D.1.2, D.1.3).
- **When**: once per finished non-empty user command that was not part of an
  agent interaction, with an empty input, while online
  (`app/src/terminal/input.rs:7312-7372`; graphql-notes D.1.5), and only if
  local history cannot answer (`app/src/ai/predict/next_command_model.rs:409-461`).
  Not per keystroke: the prefix path needs `PartialNextCommandSuggestions`
  (off).
- **UI**: only `most_likely_action` is used (`next_command_model.rs:94-107`,
  `:583-609`); `commands` and `ai_queries` have no reader in `app/src`. The
  value becomes grey ghost text in the empty input
  (`app/src/editor/view/mod.rs:3567-3591`), accepted with the usual
  autosuggestion key; acceptance is reported in the next request's
  `previous_result` (graphql-notes D.1.2).
- **Gates**: `is_intelligent_autosuggestions_enabled` = active AI && setting
  (default true, `settings/ai.rs:1286-1288`, `:2384-2386`), and
  `UserWorkspaces::is_next_command_enabled` (true without a workspace).
- **Server today**: `{"commands":[],"ai_queries":[],"most_likely_action":""}`
  (`server/src/helpers.rs:6-9`), which shows nothing.
- **Observed**: one request after typing one command, against the logging
  stub (`docs/audit/server-endpoints.md` "Observed after typing one shell
  command").
- **Implementation note**: one non-streaming completion from the user's
  default model ("predict the next shell command; output one command or
  nothing"); keep latency low, because the request is aborted when the user
  starts typing or submits (`next_command_model.rs:248-259`). Never return a
  string that starts with `{` (dropped, `next_command_model.rs:94-107`).

`/ai/predict_am_queries` (AI-mode query completion while typing) exists but
is compiled out (`PredictAMQueries` off; graphql-notes D.4).

---

## 3. Titles

### 3.1 Conversation title: from the response stream

- Client rule: "task description > initial query > fallback"
  (`app/src/ai/agent/conversation.rs:1839-1852`). The description is set by
  `ClientAction.update_task_description{task_id, description}`
  (`response.proto:359-363`; applied at `conversation.rs:3126-3135`).
- No separate title request exists in the client: no `/ai/*` or GraphQL
  title operation besides the shared-block one (§3.4) and rename (§3.3)
  (graphql-notes D.3 search coverage; B5.1 row (b)).
- `ClientAction.update_task_summary` (`response.proto:388-392`) is **not**
  handled: it falls into "Received unsupported client action"
  (`conversation.rs:3604-3606`). Do not send it.
- Server today: sends `update_task_description` once, on the first request,
  with the first line of the first user message cut to 60 characters
  (`server/src/agent/mod.rs:37`, `:262-268`, `:288-295`).
- Option: generate a short title with the model after the first turn and
  send `update_task_description` again later in the same or the next stream;
  any number of updates is fine (plain overwrite, `conversation.rs:3126-3135`).

### 3.2 Tab titles

- Agent tabs show the conversation title, or the latest user prompt when the
  tab setting `use_latest_user_prompt_as_conversation_title_in_tab_names` is
  set (`app/src/workspace/view/vertical_tabs.rs:4350-4381`); the tooltip is
  `conversation.title()` (`app/src/tab.rs:1386-1407`). No AI call.

### 3.3 Rename conversation: a REST call the server does not answer

- Entry points: `/rename-conversation <title>`
  (`app/src/terminal/input/slash_commands/mod.rs:635-648`) and the
  conversation list (`app/src/workspace/view/conversation_list/view.rs:740`).
- Call: `POST {root}/api/v1/agent/conversations/{server_conversation_id}/rename`
  with JSON `{"title": "<title>"}`, response `{"title": "<title>"}`
  (`app/src/server/server_api/ai.rs:412-422`, `:1350-1355`, `:3230-3240`;
  URL prefix `app/src/server/server_api.rs:807`), bearer token.
- Requires a server conversation id and a server-backed root task
  (`app/src/ai/blocklist/history_model.rs:749-774`).
- On success the client sets the title (`app/src/ai/conversation_rename.rs:91-104`);
  on any error it shows "Failed to rename conversation: …" and reverts
  (`conversation_rename.rs:105-118`; `history_model.rs:819-834`).
- Server today: no `/api/v1/*` route, so 404 and an error toast every time.
- Recommendation: route `POST /api/v1/agent/conversations/:id/rename` and
  echo the trimmed title (the server keeps no conversation state, so nothing
  else is needed).

### 3.4 Shared-block title

`POST /ai/generate_block_title` `{command, output}` → `{title}`, fired when
the "Share block" modal opens; errors are dropped silently
(graphql-notes D.4). The "Share" item is in the block context menu with no
login-free gate in the menu code (`app/src/terminal/view.rs:17832-17845`);
whether the modal opens in this build is UNKNOWN 1. Leave it at 404.

---

## 4. Passive suggestions: every distinct kind

### 4.1 Prompt suggestion after a command (legacy, live)

- **Call**: `POST /ai/generate_am_query_suggestions`, JSON
  `{context_messages[], system_context?, exit_code}`; response
  `{"id", "suggestion": null | {"simple":{query, should_plan_task}} | {"coding":{query, files[{file_name, line_numbers}]}}}`
  (graphql-notes D.2.2, D.2.3).
- **When**: after every finished non-empty user command not part of an agent
  interaction, success or failure, unless a built-in static rule already
  matched a successful command
  (`app/src/ai/blocklist/passive_suggestions/legacy.rs:165-175`, `:219-248`,
  `:250-332`; graphql-notes D.2.5).
- **Gates**: `PromptSuggestionsViaMAA` must be **off** (it is) for this path
  (`legacy.rs:166-169`); setting `prompt_suggestions` (default true,
  `settings/ai.rs:1301-1303`, `:2360-2362`); workspace toggle (true without a
  workspace).
- **UI**: `simple` → an inline banner under the block offering to send the
  prompt to the agent (`app/src/terminal/view.rs:16515-16560`); empty
  `query` shows nothing (`view.rs:16524-16526`). `coding` with files →
  no banner; it triggers §4.2 instead (`view.rs:16540-16542`;
  `legacy.rs:389-398`, `:719-743`).
- **Server today**: `{"id":"","suggestion":null}` (`server/src/helpers.rs:11-14`).
- **Recommendation**: implement `simple` only (one short completion, e.g. for
  failed commands "Fix the error from `<cmd>`"); never return `coding` until
  §4.2 is implemented.

### 4.2 Passive code diff (follow-up to a `coding` suggestion)

- Needs a `coding` suggestion with files, read permission for the files, a
  local session, and settings `prompt_suggestions` + `code_suggestions`
  (default true, `settings/ai.rs:1314-1316`)
  (`legacy.rs:389-445`, `:647-653`).
- **Call**: `/ai/multi-agent` in a **new** conversation with
  `input.auto_code_diff_query{query}` (`request.proto:257`) and
  `input.context.files[]` (file contents) plus the block in
  `executed_shell_commands` (`app/src/ai/blocklist/controller.rs:3098-3145`);
  metadata entrypoint `PromptSuggestion{is_coding: true}`. The client waits
  at most 25 s (`legacy.rs:53`).
- Expected answer: an `apply_file_diffs` tool call the user can accept
  (the history form is `PassiveSuggestionResultType.code_diff{diffs[{file_path, search, replace}], summary, accepted}`,
  `task.proto:2399-2428`). Not traced further.
- **Server today**: unreachable (no `coding` suggestion is ever returned);
  would answer `unsupported_input` (`server/src/agent/mod.rs:337-345`,
  `history.rs:155-189`).
- **Recommendation**: leave off.

### 4.3 Unit-test suggestion after `git commit` (live, goes to `/ai/passive-suggestions`)

- Trigger: a successful command starting with `git` and containing `commit`,
  when `code_suggestions` is on; it takes precedence over §4.1
  (`legacy.rs:243-248`, `:621-645`).
- The client runs `git show HEAD` locally, then sends a request whose input
  is `generate_passive_suggestions{attachments: [plain_text: "{\"diffs\": \"<git show output>\"}"], trigger: command_run{}}`
  (`legacy.rs:335-387`; `controller.rs:3275-3315`; `convert_to.rs:125-139`).
  Because the input type is `GeneratePassiveSuggestions` it goes to
  `POST /ai/passive-suggestions` (`crates/warp_multi_agent_client/src/lib.rs:143-167`).
- Expected answer: a `suggest_prompt` tool call with
  `inline_query_banner{title, description, query}` (`task.proto:897-913`;
  "previously used for passive unit test suggestions"), converted to
  `SuggestPromptRequest::UnitTestsSuggestion` (`crates/ai/src/agent/action/convert.rs:271-298`)
  and rendered in the block output (`app/src/ai/blocklist/block/view_impl/output.rs:751`).
- **Server today**: `init` + `finished{done}` (`server/src/agent/mod.rs:59-76`) →
  no suggestion. **Observed**: never in any `build/` log (no run committed).
- **Recommendation**: leave off; optional later.

### 4.4 MAA prompt suggestions (off)

- `PassiveSuggestionsModel` (MAA) acts only when `PromptSuggestionsViaMAA`
  is on (`app/src/ai/blocklist/passive_suggestions/maa.rs:383-389`,
  `:409-414`); the flag is off (cargo feature `prompt_suggestions_via_maa`
  not in the build). Triggers would be `shell_command_completed{executed_shell_command, relevant_files}`
  and `agent_response_completed{}` (`request.proto:283-306`); the client scans
  the stream for `suggest_prompt.prompt_chip` or `apply_file_diffs`
  (`maa.rs:636-700`).
- **Recommendation**: leave off (needs a client patch to enable).

### 4.5 In-turn `suggest_prompt` (server-emitted during a normal turn)

- The client declares `supports_suggest_prompt = true` (`impl.rs:93`) and
  `SUGGEST_PROMPT` in `supported_tools` (agent-protocol-notes §5).
- A `prompt_chip` is surfaced only with `PromptSuggestionsViaMAA` (off)
  (`app/src/ai/blocklist/action_model/execute/suggest_prompt.rs:53-62`);
  the action then waits for an accept/cancel result
  (`suggest_prompt.rs:64-74`). With the flag off nothing is shown, and
  whether the turn then hangs is UNKNOWN 4.
- **Recommendation**: never emit `suggest_prompt` in normal turns.

### 4.6 Suggested rules and suggested prompts (`show_suggestions`)

- Server-emitted `ClientAction.show_suggestions` = `Suggestions{rules[]{name, content, logging_id}, workflows[]{name, prompt, logging_id}}`
  (`response.proto:337`; `suggestions.proto:11-26`), applied at
  `conversation.rs:3534-3548`.
- The client accumulates them and sends them back in every later request as
  `Request.existing_suggestions` (`conversation.rs:2563-2572`; `impl.rs:147-149`),
  so the server can avoid repeating itself.
- Rendered as "suggested rule" chips when `SuggestedRules` (ON) and the
  setting `rule_suggestions` (default true, `settings/ai.rs:1365-1367`) are
  on (`app/src/ai/blocklist/block.rs:2590-2600`). Accepting creates a Drive
  `JsonAIFact` rule carrying `suggested_logging_id` (`ai_fact.rs:45-48`),
  which arrives at this server through `BulkCreateObjects` /
  `CreateGenericStringObject`.
- **Server today**: never emitted. **Recommendation**: optional; pairs well
  with §1.3.

### 4.7 Other suggestion-like behaviour

- `suggest_new_conversation` tool (always in `supported_tools`;
  agent-protocol-notes §5): a server-emitted suggestion to start fresh. Not
  needed.
- Static prompt suggestions after well-known successful commands: local,
  no server call (`legacy.rs:655-675`;
  `app/src/ai/blocklist/passive_suggestions/static_prompt_suggestions.rs:19`).
- `/ai/generate_input_suggestions` `ai_queries[]`: parsed, never used (§2).

---

## 5. Conversation history, compaction, usage

### 5.1 History handling (established)

The client resends the whole conversation on every request:
`task_context.tasks` holds each active task's server-authored messages, and
only what the server sent back is in it (agent-protocol-notes §0 item 1, §4).
The server keeps no state (`server/src/agent/history.rs:68-118`). Opaque
round-trip fields exist for server state if ever needed:
`Task.server_data` (`task.proto:57-58`; updated by
`ClientAction.update_task_server_data`, handled at `conversation.rs:3390-3396`)
and `Message.server_message_data` (`task.proto:334-335`).

When the history is too long the server today trims the chat it sends to the
provider (oldest tool outputs first, then whole turns), estimating 3
characters per token against 80 % of the window
(`server/src/agent/budget.rs:1-29`); the terminal's copy is untouched and the
user is not told.

### 5.2 Summarisation in the protocol

| Piece | Where | State |
|---|---|---|
| User command `/compact [instructions]` | `app/src/search/slash_command_menu/static_commands/commands.rs:684-700`; parsed to `SlashCommandRequest::Summarize` (`app/src/ai/blocklist/controller/slash_command.rs:56-61`) | flag `SummarizationConversationCommand` ON |
| `/compact-and <prompt>` (compact, then send a prompt) | `commands.rs:702-716` | ON |
| Request input `summarize_conversation{prompt}` (prompt may be empty) | `request.proto:323-327`; built at `convert_to.rs:201-210` from `slash_command.rs:278-280` | sent on `/compact` |
| History form `SystemQuery.summarize_conversation{prompt}` | `task.proto:492-508`, `:551-555` | server echoes it |
| Output message `Message.summarization{finished_duration, conversation_summary{summary, token_count}}` | `task.proto:577-596` | client renders the summary as markdown (`app/src/ai/agent/api/convert_from.rs:405-440`); "summarising" while `finished_duration` is unset (`conversation.rs:878-897`) |
| `StreamFinished.conversation_usage_metadata.summarized` | `response.proto:98-99` | sticky "was summarised" flag (`conversation.rs:2526-2530`) |
| Message replacement (`MoveMessagesToNewTask{source_task_id, new_task, first_message_id, last_message_id, expected_message_count, replacement_messages}`) | `response.proto:410-432`; client support `conversation.rs:3550` | only used when `supports_summarization_via_message_replacement`, which is **false** (flag off, `impl.rs:105-106`) |
| Context-window-exceeded finish | `StreamFinished.context_window_exceeded` → error block "ContextWindowExceeded" presentation | `app/src/ai/blocklist/controller.rs:4549-4553`; `app/src/ai/blocklist/view_util.rs:148-151` |

So with this client the classic approach applies: the conversation keeps
every message and the server must itself treat the newest `summarization`
message as the cut-off when building the provider chat. A plan:

1. On `summarize_conversation`: echo a `system_query{summarize_conversation{prompt}}`
   message, ask the model for a summary of the history (plus the user's
   instructions), stream it as one `summarization.conversation_summary`
   message (send it without `finished_duration` first, then update with the
   duration and `token_count`), finish with `conversation_usage_metadata{summarized: true, context_window_usage: <new estimate>}`.
2. In `history.rs`: start the chat at the newest `summarization` message
   (as a user or system message "Summary of the conversation so far: …")
   and drop everything before it.
3. Optionally do the same automatically when `budget::fit` would drop turns,
   instead of silent trimming.

Server today: `summarize_conversation` → "This build's server does not
support "summarize_conversation" yet." (`server/src/agent/history.rs:423`;
`mod.rs:337-345`).

### 5.3 Usage and context-window display

All fed by `StreamFinished` (`response.proto:61-163`), applied after each
stream (`app/src/ai/blocklist/controller.rs:4500-4517` →
`app/src/ai/blocklist/history_model.rs:2101` →
`conversation.rs:2497-2531`). Nothing is fetched separately; the GraphQL
`GetConversationUsage` feeds only the billing usage history page
(`app/src/settings_view/billing_and_usage/usage_history_entry.rs:7`), which
the login-free build removes (graphql-notes B5.8).

| UI | Field(s) | Where |
|---|---|---|
| Context-window ring in the agent input footer, tooltip "N% context remaining" | `conversation_usage_metadata.context_window_usage` (float 0-1) | `app/src/ai/blocklist/agent_view/agent_input_footer/mod.rs:2186-2215`, shown with `ContextWindowUsageV2` (ON, `:2351-2355`); icon steps `app/src/ai/blocklist/usage/mod.rs:11-` |
| Usage footer (opened by the user on a response): per-model token rows | `warp_token_usage`, `byok_token_usage` (keyed by model id), `custom_endpoint_token_usage` (keyed by custom `config_key`), each `ModelTokenUsage{model_id, total_tokens, token_usage_by_category}` (deprecated in proto but still read) | `conversation.rs:138-200`; `app/src/terminal/view.rs:7259-7283`; category `primary_agent` (`crates/persistence/src/model.rs:1253`) |
| same footer: context breakdown | `context_window_segments[]{segment_type: SYSTEM_PROMPT|TOOL_DEFINITIONS|CONVERSATION_HISTORY|LATEST_INPUT|IMAGES|OTHER, token_count}` | `response.proto:124-163`; `app/src/ai/blocklist/usage/conversation_usage_view.rs:320` (`ContextWindowUsageBreakdown` ON) |
| same footer: tool calls, files changed, lines, commands | `tool_usage_metadata` | `conversation.rs:2514-2518`; `view.rs:7270-7279` |
| same footer: credits, cost | `credits_spent`, `total_charges`, `request_charges` | `conversation.rs:2497-2509` (meaningless here; leave 0) |
| Per-turn context usage | `Message.request_metadata.context_window.usage` (server-authored message) | `task.proto:368-400`; `conversation.rs:3734-3743` |

Server today: `StreamFinished` carries only `reason` and
`should_refresh_model_config: false` (`server/src/agent/events.rs:131-139`),
so the ring always shows 100 % remaining and the footer shows no tokens.

Recommendation: fill `conversation_usage_metadata{context_window_usage, total_input_tokens, byok_token_usage{<provider/model id>: {model_id, total_tokens, token_usage_by_category{"primary_agent": n}}}, tool_usage_metadata}`
on every `finished`, from the provider's `usage` when it reports one, else
the `budget.rs` estimate. Totals must be cumulative for the conversation;
since the server is stateless, recompute from history (estimate) or carry a
running total in `Task.server_data`.

---

## 6. Other AI entry points

### 6.1 `#` natural-language command search: GraphQL `GenerateCommands`

- Trigger: typing `#` at the start of the terminal input opens command
  search with the natural-language filter (`app/src/terminal/input.rs:522`,
  `:10855-10867`; setting `enable_ai_command_search_hash_trigger`, default
  true, `app/src/settings/input.rs:165-167`; filter atom `#`,
  `crates/warp_search_core/src/data_source.rs:44-47`). The AI data source is
  registered when `is_any_ai_enabled`, debounced 50 ms, not in zero state
  (`app/src/search/command_search/view.rs:230-245`).
- Call: `POST /graphql/v2?op=GenerateCommands`, variables
  `{input: {prompt}, requestContext}`
  (`app/src/server/server_api/ai.rs:2538-2573`;
  `crates/graphql/src/api/mutations/generate_commands.rs`). The client passes
  no shell or cwd context (`ai_execution_context` is unused, `ai.rs:2541-2542`).
- Minimal success body:
  ```json
  {"data":{"generateCommands":{"__typename":"GenerateCommandsOutput",
    "status":{"__typename":"GenerateCommandsSuccess","commands":[
      {"command":"find . -name '*.log' -mtime +7 -delete","description":"Delete logs older than a week","parameters":[]}]},
    "responseContext":{"serverVersion":null}}}}
  ```
  Parameters are `{id, description}`; failure is
  `{"__typename":"GenerateCommandsFailure","type":"AI_PROVIDER_ERROR"|"BAD_PROMPT"|"OTHER"|"RATE_LIMITED"}`
  (`generate_commands.rs` enum `GenerateCommandsFailureType`).
- Results become `WorkflowType::AIGenerated` rows in command search
  (`app/src/search/command_search/warp_ai.rs:197-220`).
- Server today: 404 (unhandled). **Implement**: one non-streaming completion
  returning a JSON list of 1-3 commands.

### 6.2 Workflow "autofill": GraphQL `GenerateMetadataForCommand`

- From the Drive workflow editor (`app/src/workflows/workflow_view.rs:2592-2600`;
  `app/src/drive/workflows/ai_assist.rs:91`).
- Variables `{input: {command}, requestContext}`; success
  `{title, description, parameterizedCommand, parameters[{name, description, value}]}`
  (`crates/graphql/src/api/mutations/generate_metadata_for_command.rs:62-73`, `:113-114`).
- Server today: 404 → editor error state (graphql-notes B5.10). Visibility of
  the button: UNKNOWN 2. Implement if cheap.

### 6.3 Commit message and PR text: `POST /ai/generate_code_review_content`

Shapes and fallbacks in graphql-notes D.3 (row 5). Gate:
`GitOperationsInCodeReview` ON && setting `git_operations_autogen_enabled`
(default true, `settings/ai.rs:1351-1356`, `:2380-2382`) &&
`is_git_operations_ai_enabled` (true without a workspace,
`app/src/workspaces/user_workspaces/billing_workspace_settings.rs:136-146`).
Request `{output_type: "commit_message"|"pr_title"|"pr_description", diff, branch_name?, commit_messages?}`,
response `{content}`; empty `content` counts as failure. Server today: 404
→ warn log, the dialog falls back to manual entry. Implement (one
completion).

Related agent-side code review inputs (`code_review`, `fetch_review_comments`,
`request.proto:312-321`) are answered "unsupported" today; leave off.

### 6.4 Voice input: `POST /ai/transcribe`

- Request `TranscribeRequest{provider: "wispr", audio: <base64 WAV>, language?}`
  (other optional fields skipped when absent)
  (`app/src/server/voice_transcriber.rs:30-38`;
  `app/src/ai/voice/transcribe/api/request.rs:42-72`); response
  `{"text": "..."}`. Non-2xx → toast "An error occurred while processing
  your voice input."; 429 with `X-Warp-Error-Code: OUT_OF_CREDITS` → limit
  toast (`app/src/server/server_api.rs:1296-1350`; graphql-notes D.3).
- Gate: cargo `voice_input` (enabled by `gui`, `app/Cargo.toml:751`), any-AI,
  setting (default true) (`settings/ai.rs:1378-1380`, `:2388-2393`).
- Server today: 404. Implement only if the configuration names a
  transcription endpoint (OpenAI-compatible `/audio/transcriptions`);
  otherwise keep 404 (the toast is honest).

### 6.5 "Ask Warp AI" / explain an error

With `AgentMode` ON, "Ask Warp AI" on a block or selection attaches the block
or text as agent context and opens the agent input
(`app/src/terminal/view.rs:20376-20466`, branch at `:20462-20466`); it is an
ordinary `/ai/multi-agent` request carrying `executed_shell_commands` or
`selected_text`, both ignored today (§1.1). The legacy `GenerateDialogue`
panel is not reached from there.

### 6.6 Model choices per feature

- `GetFeatureModelChoices` is sent once per start by patch 0008
  (`app/src/auth/auth_manager.rs:331-354`; `app/src/ai/llms.rs:2044-2054`);
  answered with the same list for `agentMode`, `planning`, `coding`,
  `cliAgent`, `computerUseAgent` (`server/src/graphql.rs:8`, `:25`, `:60-90`).
  Shape: agent-protocol-notes §7.
- Per request only `model_config.base`, `.cli_agent`, `.computer_use_agent`
  arrive (§1.5); the server routes on `base` alone (`history.rs:74-77`).
  `cli_agent` matters only for the CLI subagent, `computer_use_agent` only
  with computer use (`LocalComputerUse` off).

### 6.7 Status calls

- `GetAICreditAvailability`: now answered `available: true, denialReason: NONE, creditSource: null`
  (`server/src/graphql.rs:26-30`); it was the most frequent `unhandled`
  operation in older logs (§7).
- `GetRequestLimitInfo` after every agent response: answered (agent-protocol-notes §8).
- Thumbs-down `ProvideNegativeFeedbackResponseForAiConversation`: 404 is
  fine (graphql-notes B5.5).

### 6.8 Embeddings and relevant files

Codebase indexing is manual-only in this build and uses seven GraphQL
operations (graphql-notes B5.7); `/ai/relevant_files` is used by the agent's
outline search (graphql-notes D.3). The server does not offer
`search_codebase`, so neither is reached through the agent. Leave off.

---

## 7. What the real terminal sent in recorded runs

`grep unhandled` over every `server.log` under `build/` (67 files; runs from
2026-12-19 and 2026-12-20, including `build/melious/*`, `build/e2e-openai/*`,
`build/e2e-drive-task6-*`, `build/omit`, `build/pkg-e2e/picker`):

| Count | Line |
|---|---|
| 106 | `unhandled method=POST path=/graphql/v2 operation=GetAICreditAvailability` |
| 76 | `unhandled method=POST path=/graphql/v2 operation=GetWorkspacesMetadataForUser` |
| 76 | `unhandled method=POST path=/graphql/v2 operation=GetUpdatedCloudObjects` |
| 8 | `unhandled method=POST path=/graphql/v2 operation=GrabNotebookEditAccess` |
| 5 | `unhandled method=GET path=/graphql/v2 operation=` (Drive websocket upgrade attempts before the websocket existed) |

Including the `.txt` transcripts that copy server output (duplicates of the
above) adds `TrashObject` (11). Every one of these is handled by the current
server: `GetAICreditAvailability` in `server/src/graphql.rs:26-30`, the rest
in `server/src/drive/ops.rs` and `server/src/drive/ws.rs`. `build/followups/`
(the newest runs) contains no `unhandled` line.

Agent inputs seen (`agent_request … inputs=` lines, all `server.log` files):
only `user_query` and `tool_call_result:{run_shell_command, read_shell_command_output, apply_file_diffs, read_files, file_glob_v2}`.
No `/ai/passive-suggestions`, `summarize_conversation`, rename, `#` search,
`/ai/generate_*` (other than the two helpers) or `/api/v1/*` request appears
in any log: none of the recorded runs exercised the extras. The two helper
endpoints were seen only against the logging stub
(`build/pkg-stub/requests.jsonl`: one `/ai/generate_input_suggestions`, one
`/ai/generate_am_query_suggestions`).

---

## 8. Recommended order (for the plan)

1. Render what the request already carries: `referenced_attachments`
   (blocks, Drive objects, plans, file paths), `selected_text`,
   `executed_shell_commands`, `images` for vision models (§1.1, §1.4).
2. Drive rules from the server's own store under `rules_enabled`, with
   `RULE` citations (§1.3).
3. MCP tools from `mcp_context` (§1.6).
4. Usage metadata on `finished` (§5.3) and `/compact` with
   history cut-off (§5.2).
5. Rename endpoint (§3.3).
6. Cheap one-shot helpers: next command (§2), prompt suggestion `simple`
   (§4.1), `GenerateCommands` (§6.1), commit/PR text (§6.3),
   `GenerateMetadataForCommand` (§6.2).
7. Optional: LLM conversation titles (§3.1), suggested rules (§4.6),
   unit-test banner (§4.3), voice (§6.4).

Leave off: MAA passive suggestions, in-turn `suggest_prompt`, passive code
diffs, `predict_am_queries`, codebase indexing, shared-block titles, cloud
conversation operations.

---

## UNKNOWN

1. **Does the block "Share" modal open, and so send `/ai/generate_block_title`?**
   The menu item has no login-free gate (`app/src/terminal/view.rs:17832-17845`),
   but the modal's own checks were not traced. Experiment: right-click a
   finished block → Share; watch the server log for
   `unhandled … path=/ai/generate_block_title`.
2. **Is the workflow-editor "autofill" control visible?** Experiment: open a
   Drive workflow, look for the AI autofill control, click it; watch for
   `operation=GenerateMetadataForCommand`.
3. **What does `#` command search show on a 404?** graphql-notes B5.10 says
   "an error row"; not rendered here. Experiment: type `# list big files`,
   screenshot (`scripts/ui-shot.sh`), check for `operation=GenerateCommands`.
4. **Does a server-emitted `suggest_prompt.prompt_chip` stall the turn with
   `PromptSuggestionsViaMAA` off?** The executor waits on a result channel
   (`suggest_prompt.rs:64-74`) and nothing is shown. Experiment: scripted
   provider that emits one `suggest_prompt` call, then see whether the
   conversation ends or stays "running".
5. **Does `git commit` in a repo send `/ai/passive-suggestions`, and is the
   `init`+`done` answer handled cleanly** (new passive conversation with no
   `create_task`)? Experiment: commit in a scratch repo inside the headless
   terminal; check the server log and the block list for stray UI.
6. **Exact `InputContext` of a real request** (auto-attached blocks,
   `updated_skills_context` on the first request, git repository/PR fields,
   image bytes). Experiment: temporarily log the decoded request (debug
   build of the server, or the logging stub with a protobuf dump) for one
   prompt after running a command, with text selected and an image attached.
7. **Is the footer usage view usable with only BYOK-style token rows and
   zero credits** (no odd "0 credits" or cost lines)? Experiment: return a
   `conversation_usage_metadata` with `byok_token_usage` only and open the
   usage footer.
8. **Does a second `update_task_description` in a later stream (LLM title
   after the first turn) update the tab immediately?** Code says plain
   overwrite (`conversation.rs:3126-3135`); the tab refresh path was not
   traced. Experiment: scripted second turn that sends a new description.
9. **Does the client accept a `summarization` message added by
   `add_messages_to_task` and then updated with `finished_duration`, and
   does it keep the "was summarised" banner state across restarts?**
   Experiment: implement step 1 of §5.2 against the scripted provider and
   restart the terminal.
10. **Is voice input usable on the Linux build** (microphone access,
    mic button visibility)? Experiment: settings → AI → voice input on,
    press the mic button, watch for `path=/ai/transcribe`.
11. **`system_context` inner shape** in the JSON helpers (graphql-notes D.5
    U3) — needed only to give the next-command and prompt-suggestion
    completions shell/OS facts. Experiment: log one request body from each
    helper.
12. **Whether Warp's own server used the summarisation message as a history
    cut-off or kept a server-side copy** cannot be read from the client; the
    plan in §5.2 does not depend on it, but the expected `token_count`
    semantics (summary tokens vs. tokens saved) are unknown. Experiment: none
    available offline; choose "tokens of the summary".
