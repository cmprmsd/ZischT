# Remaining agent tools: protocol reference for the implementation plan

Read-only source research, 2026-12-20. Nothing was built or run. Companion to `docs/research/agent-protocol-notes.md` (cited below as **APN §n**); facts established there are cited, not repeated.

Sources and citation forms:

- **Protos** at the pinned rev `c70916a` (`upstream/Cargo.toml:358`, same rev in `server/Cargo.toml:37`). Canonical location inside the build container: `/cargo/git/checkouts/warp-proto-apis-2098b3a955068931/c70916a/apis/multi_agent/v1/`. Copy used for reading: `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/proto/apis/multi_agent/v1/`. The `syntax = "proto3"` copies under `packaging/*/src/target/*/build/warp_multi_agent_api/*/out/` have identical line numbers. Cited as `task.proto:N`, `request.proto:N`, `attachment.proto:N`, `todo.proto:N`, `document_content.proto:N`, `skill.proto:N`, `input_context.proto:N`, `response.proto:N`.
- **Client**: paths relative to `upstream/` (branch `local`, HEAD `7eaab0e`).
- **Server**: paths relative to `server/`.

The server does not encode protobuf by hand: it uses the generated prost crate `warp_multi_agent_api` at the same rev (`server/Cargo.toml:37`; e.g. `server/src/agent/tools.rs:11-18`). Rust names below are the prost names (`api::message::tool_call::Tool::CallMcpTool`, etc.); field numbers are given for cross-checking.

"Flag state" means the login-free package build: `warp-oss` built with `release_bundle,gui,nld_classifier_v2,skip_login` plus the `app` crate's default cargo features (`packaging/warp-local/PKGBUILD:68`, `:102`). Enabled flags are: cargo-feature flags from `app/src/features.rs` whose feature is in `app/Cargo.toml` `default` (starts at `app/Cargo.toml:511`), plus `RELEASE_FLAGS` (`crates/warp_features/src/lib.rs:1125-1141`, because `release_bundle` makes `is_release_bundle()` true, `crates/warp_core/src/channel/state.rs:159-161`, `app/src/features.rs:31-33`), minus `LOCAL_BUILD_DISABLED_FLAGS` (`crates/warp_features/src/lib.rs:1146-1208`, applied at `app/src/features.rs:11` and `:572`). `DOGFOOD_FLAGS` (`lib.rs:1057-1118`) are only for the `local` binary (`app/src/bin/local.rs:10`) and are **off** here; the `oss` binary adds no channel flags (`app/src/bin/oss.rs:10-25`).

---

## 0. Summary table

"Sent?" = is the `ToolType` in `Request.settings.supported_tools` for a normal local session in the login-free build with default settings (§5.1). "Local" = the client executes it without any Warp-hosted service.

| Tool (call oneof field in `Message.ToolCall.tool`) | `ToolType` | Result (request-side field / history-side field) | Sent? | Local? | Flags (login-free) | Recommendation |
|---|---|---|---|---|---|---|
| `call_mcp_tool = 12` | `CALL_MCP_TOOL = 9` | `call_mcp_tool` 12 / 16 | yes (always) | yes (MCP servers run in the client) | `McpServer`, `MCPGroupedServerContext`, `FileBasedMcp`, `McpOauth` on | **support** |
| `read_mcp_resource = 11` | `READ_MCP_RESOURCE = 8` | `read_mcp_resource` 11 / 15 | yes | yes | as above | **support** |
| `read_shell_command_output = 23` | `READ_SHELL_COMMAND_OUTPUT = 20` | 22 / 27 | yes | yes | `LrcActivitySignal` on | already supported (`wait_for_command`) |
| `write_to_long_running_shell_command = 13` | `WRITE_TO_LONG_RUNNING_SHELL_COMMAND = 10` | 13 / 17 | yes | yes | none | **support** |
| `transfer_shell_command_control_to_user = 31` | `TRANSFER_SHELL_COMMAND_CONTROL_TO_USER = 28` | 30 / 35 | no (only in `supported_cli_agent_tools`) | yes | `TransferControlTool` on | defer (CLI-subagent tool) |
| `subagent = 19` (+ `create_task`) | `SUBAGENT = 16` | server-authored `subagent` (history 23 only) | yes | n/a (no client execution) | none | defer; optional later |
| `create_documents = 22` | `CREATE_DOCUMENTS = 19` | 21 / 26 | yes | yes (plus Drive autosync, §3.1) | none | **support** |
| `edit_documents = 21` | `EDIT_DOCUMENTS = 18` | 20 / 25 | yes | yes | none | **support** |
| `read_documents = 20` | `READ_DOCUMENTS = 17` | 19 / 24 | yes | yes (Drive fallback) | none | **support** |
| `Message.update_todos = 10` (not a tool) | none | nothing comes back | n/a (`supports_todos_ui = true`) | yes | none | **support** |
| `ask_user_question = 32` | `ASK_USER_QUESTION = 29` | 31 / 36 | yes (flag on, setting `AlwaysAsk`) | yes | `AskUserQuestion` on | **support** |
| `suggest_plan = 7`, `suggest_create_plan = 8` | `SUGGEST_PLAN = 4`, `SUGGEST_CREATE_PLAN = 5` | 6,7 / 7,8 | no | client rejects them | none | never send |
| `run_agents = 35` | `RUN_AGENTS = 32` | `run_agents_result` 34 / 39 | yes (orchestration on by default) | no (Warp agent runs) | `MultiLevelOrchestration` off, `CloudAgentRunners` disabled | unavailable |
| `send_message_to_agent = 30` | `SEND_MESSAGE_TO_AGENT = 27` | 29 / 34 | yes | no (public API `agent/messages`) | none | unavailable |
| `wait_for_events = 36` | `WAIT_FOR_EVENTS = 33` | 35 / 40 | yes | local timer only | none | unavailable |
| others: §4 | | | | | | §4 |

Five facts most likely to matter for the plan:

1. **MCP servers run inside the terminal.** The request carries their tools in `Request.mcp_context.servers[]` (field 6); the server emits `call_mcp_tool{name, args, server_id}` and gets `CallMCPToolResult` back. `args` must be present (an empty `Struct` for no arguments) or the client rejects the whole `add_messages_to_task` action (§1).
2. **Plans are client-side documents.** `create_documents` creates a UUID-identified AI document that opens in a pane and returns its id; `edit_documents`/`read_documents` address it by that UUID. Todos are a plain `Message.update_todos` the server writes into the task; nothing comes back (§3).
3. **`ask_user_question.recommended_option_index` defaults to 0, which marks option 0 as recommended**; send `-1` for "no recommendation". Only `multiple_choice` questions are understood. A cancelled question comes back as `error{"Cancelled by user"}`, not as a missing result (§3.4).
4. **A user query typed while a command runs arrives as `cli_agent_user_query`** (`request.proto:96-118`), which the server reports as unsupported today (`server/src/agent/history.rs:161-176`, `:194-203`). Supporting long-running commands means handling it, and `write_to_long_running_shell_command` asks for approval on every write under the default profile (§2).
5. **`supported_tools` includes `RUN_AGENTS`, `SEND_MESSAGE_TO_AGENT`, `WAIT_FOR_EVENTS`, `UPLOAD_FILE_ARTIFACT`, `SEARCH_CODEBASE`, `FETCH_CONVERSATION`, `SUGGEST_PROMPT`, `INIT_PROJECT`, `OPEN_CODE_REVIEW`, `INSERT_REVIEW_COMMENTS`, `READ_SKILL` by default**, although several need Warp's cloud. The server must keep its own allowlist rather than offer everything listed (§4, §5.1).

---

## Today's server handling (baseline)

- Offered functions: `run_shell_command`, `wait_for_command` (= `read_shell_command_output`), `read_files`, `edit_files` (= `apply_file_diffs`), `grep`, `find_files` (= `file_glob_v2`), each only when its `ToolType` is in `supported_tools` or the list is empty (`server/src/agent/tools.rs:31-43`, `:54-56`).
- A model call to any other name gets a repair message: "There is no tool named ..." / "The tool ... is not available in this session" (`server/src/agent/tools.rs:325-345`).
- History calls outside the catalogue are rendered to the model as function `unavailable_tool` with `{"tool": <protocol name>}` (`server/src/agent/history.rs:315-336`; names `server/src/agent/tools.rs:605-645`).
- Results: re-wrap request-side to history-side for every variant (`server/src/agent/tools/results.rs:10-78`); rendering for the model exists only for the six tools and `cancel`; anything else becomes "The {name} tool returned a result this server cannot read yet." (`server/src/agent/tools/render.rs:24-37`).
- Inputs: only `user_query` and `tool_call_result` inside `user_inputs`, plus `resume_conversation` and `query_with_canned_response`; every other input (including `cli_agent_user_query`) is `TurnKind::Unsupported` (`server/src/agent/history.rs:160-203`).
- `Request.mcp_context` and `Request.settings.supported_cli_agent_tools` are not read anywhere in `server/src` (grep: no matches).
- The root task is the one without `dependencies.parent_task_id`, else the first (`server/src/agent/history.rs:140-151`).

---

## 1. MCP tools and resources

### 1.1 Where MCP servers live

MCP servers are configured and run **in the terminal client**; the companion server never talks MCP.

- The client keeps them in `TemplatableMCPServerManager` (`app/src/ai/mcp/templatable_manager.rs`); active ones come from Warp Drive objects of type `TemplatableMCPServer` (`app/src/ai/mcp/templatable.rs:1-34`, JSON object type at `:34`), from file-based configs (`.mcp.json` in repos, global `~/.warp/.mcp.json`, other providers' files such as `~/.claude.json`; `app/src/ai/mcp/file_based_manager.rs:339-372`), from CLI-spawned servers, and built-in Warp-hosted servers (`app/src/ai/agent/api.rs:277-301`).
- Calls go to an `rmcp` peer in the client: `reconnecting_peer.call_tool(...)` (`app/src/ai/blocklist/action_model/execute/call_mcp_tool.rs:151-166`), `read_resource(...)` (`app/src/ai/blocklist/action_model/execute/read_mcp_resource.rs`, execute body).
- Flags: `McpServer` (`app/src/features.rs:180-181`, cargo `mcp_server` default at `app/Cargo.toml:545`), `MCPGroupedServerContext` (`features.rs:330-331`, `Cargo.toml:601`), `FileBasedMcp` (`features.rs:310-311`, `Cargo.toml:655`), `McpOauth` (`features.rs:308-309`, `Cargo.toml:579`): all **on**. `FactoryMcp` and `PreviewUrlsMcp` (Warp-hosted servers) are in `LOCAL_BUILD_DISABLED_FLAGS` (`crates/warp_features/src/lib.rs:1197-1198`): **off**. `McpJsonTreeView` (JSON tree rendering of MCP calls) is dogfood-only (`lib.rs:1107`): **off**, cosmetic.

### 1.2 How the tool list reaches the server: `Request.mcp_context`

`Request.mcp_context = 6` (`request.proto:41`), type `Request.MCPContext` (`request.proto:701-750`):

| Message | Fields |
|---|---|
| `MCPContext` | `resources = 1` (deprecated, flat), `tools = 2` (deprecated, flat), `servers = 3` (repeated `MCPServer`) |
| `MCPContext.MCPServer` | `name = 1`, `description = 2`, `resources = 3` (repeated `MCPResource`), `tools = 4` (repeated `MCPTool`), `id = 5`, `identity = 6` (`MCPServerIdentity`) |
| `MCPContext.MCPTool` | `name = 1`, `description = 2`, `input_schema = 3` (`google.protobuf.Struct`, the JSON schema object) |
| `MCPContext.MCPResource` | `uri = 1`, `name = 2`, `description = 3`, `mime_type = 4` |
| `MCPServerIdentity` (`task.proto:1802-1814`) | `display_name = 1`, `integration = 2` (`MCPIntegration`, `task.proto:1821-1834`: `MCP_INTEGRATION_UNSPECIFIED = 0`, `LINEAR = 1`, `SLACK = 2`, `JIRA = 3`, `LINEAR_AGENT_SESSION = 4`, `GITHUB = 5`), `managed_server_uid = 3` |

Client construction:

- With `MCPGroupedServerContext` on (it is), servers are grouped: `MCPServer{ name, description, id: installation_id().to_string(), warp_id, resources, tools }` (`app/src/ai/agent/api.rs:303-313`); the flat lists are empty (`api.rs:318-323`; `app/src/ai/agent/api/convert_to.rs:1092-1098`).
- **No active servers means `mcp_context` is absent** (`api.rs:315-317`), so treat a missing field as "no MCP".
- `id` is the installation UUID string; `identity` is set only for well-known integrations or a managed UUID, else unset (`convert_to.rs:1020-1042`).
- A tool whose schema does not convert to a JSON object is dropped (`convert_to.rs:997-1010`). `description` may be empty.
- The list is rebuilt for every request (`api.rs:262-325`), so it can change mid-conversation.

Server plan implication: build one provider function per `(server.id, tool.name)` and keep a mapping back, since provider function names have charset/length limits and two servers can expose the same tool name. The client itself resolves by `server_id` first, then by tool name alone (`call_mcp_tool.rs:136-140`).

### 1.3 The call: `Message.ToolCall.CallMCPTool`

`call_mcp_tool = 12` (`task.proto:622`), message at `task.proto:879-894`:

| Field | Meaning |
|---|---|
| `name = 1` | MCP tool name as listed in `MCPTool.name` (bare, not prefixed) |
| `args = 2` | `google.protobuf.Struct`, named JSON arguments |
| `server_id = 3` | `MCPServer.id` from the request |
| `server_identity = 4` | Warp's server copies the request's `identity` here with `display_name` filled from `name` (`task.proto:1792-1801`); clients round-trip it. Optional for us. |

Client conversion (`crates/ai/src/agent/action/convert.rs:243-270`):

- **`args` unset is an error**: `ToolToAIAgentActionError::CallMCPToolArgsError("missing args")` (`:248-251`). Errors from `to_action` propagate (`app/src/ai/agent/api/convert_from.rs:243`, `:685-689`) and fail the whole message batch (`app/src/ai/agent/task.rs:942-958`, `output_messages?`), i.e. the `add_messages_to_task` action fails (APN §3, "first action that returns an error aborts the rest"). Always send `args: Some(Struct{fields: {}})` at minimum.
- `server_id` is parsed as a UUID only when `MCPGroupedServerContext` is on; an unparseable id becomes `None` (`convert.rs:261-265`), and the executor then finds the server by tool name alone (`call_mcp_tool.rs:136-140`).
- Numbers: `Struct` stores all numbers as f64; the client coerces whole numbers to integers where the tool's schema says `"type": "integer"` (`call_mcp_tool.rs:122-133`).
- Arguments that are not a JSON object yield `CallMCPToolResult::Error("MCP server tool input not an object")` (`call_mcp_tool.rs:113-117`); unknown server/tool yields `Error("MCP server for tool not found")` (`:142-146`).

Permission: auto-run is decided by `BlocklistAIPermissions::can_call_mcp_tool` (`app/src/ai/blocklist/permissions.rs:822-850`), from the profile's `mcp_permissions`, default `ActionPermission::AgentDecides` (`crates/cloud_object_models/src/ai_execution_profile.rs:403`). The call has no "risky" flag; how `AgentDecides` maps for MCP is inside `can_use_mcp_server` (not read; see UNKNOWN U1).

UI while running: "Calling \"{name}\" MCP tool on {server}..." (`app/src/ai/blocklist/block/view_impl/common.rs`, around `:370-377`); the block streams the call as "MCP Tool: {name} ({args})" (`app/src/ai/blocklist/block.rs:2160-2186`).

### 1.4 The result: `CallMCPToolResult`

Request-side `call_mcp_tool = 12` (`request.proto:200`), history-side `call_mcp_tool = 16` (`task.proto:1294`). Message at `task.proto:1760-1790`:

```
CallMCPToolResult { oneof result { Success success = 1; Error error = 2; } }
  Success { repeated Result results = 1; }
    Result { oneof result { Text text = 1; Image image = 2; MCPResourceContent resource = 3; } }
      Text  { string text = 1; }
      Image { bytes data = 1; string mime_type = 2; }   // data is already base64 text, as bytes
  Error { string message = 1; }
```

Client production (`crates/ai/src/agent/action_result/convert.rs:634-657`, `:1302-1352`; `call_mcp_tool.rs:313-387`):

- `is_error: true` from the MCP server becomes `error{message}`: the structured content as JSON text, else the joined text blocks, else "MCP tool call returned an error." (`call_mcp_tool.rs:322-359`).
- Content blocks: text, image, embedded resource kept; audio and resource links dropped with a warning (`action_result/convert.rs:1319-1345`).
- Transport/service failure: `error{ e.to_string() }` (`call_mcp_tool.rs:373-383`).
- Cancel/reject: no result at all (`action_result/convert.rs:655`), the usual dangling call (APN §4).

Rendering for the model: concatenate texts; images can be passed to a vision model (`data` is the base64 text as bytes, `task.proto:1778-1785`) or described as "[image mime]"; resources as below.

### 1.5 MCP resources

Listing: `MCPServer.resources[]` (§1.2). Call `read_mcp_resource = 11` (`task.proto:621`), message `task.proto:865-876`: `uri = 1`, `server_id = 2`, `server_identity = 3`.

Client: converts to `ReadMCPResource{ server_id (UUID or None), uri: Some(uri), name: "" }` (`crates/ai/src/agent/action/convert.rs:227-240`). The executor **ignores `server_id`** and finds the resource by exact `uri` among all servers' resources (`read_mcp_resource.rs` execute: `server_id: _`, `.find(|resource| &resource.uri == uri)`); errors "MCP server resource not found" / "MCP server for resource not found". Only URIs that appear in the listing work (no templated URIs).

Result `ReadMCPResourceResult` (`task.proto:1697-1711`; request 11, history 15): `success{ contents[]: MCPResourceContent }` or `error{message}`. `MCPResourceContent` (`task.proto:1672-1695`): `uri = 1`, oneof `content_type { Text text = 2 {content = 1, mime_type = 2}; Binary binary = 3 {data = 1, mime_type = 2} }`. Built at `action_result/convert.rs:601-631`, `:1090-1124`. Cancel: no result.

---

## 2. Long-running commands

APN §5.1 already establishes: the 2-second rule, `LongRunningShellCommandSnapshot` (`attachment.proto:54-85`), `ReadShellCommandOutput` with `duration`/`on_completion` and the 120 s cap, and that a root-task `read_shell_command_output` works without a CLI subagent (U1, observed). Not repeated here.

### 2.1 How a `run_shell_command` result says "finished" vs "still running"

`RunShellCommandResult.result` oneof (`task.proto:1486-1516`): `command_finished = 5` (`ShellCommandFinished`, `task.proto:1741-1747`) means it exited; `long_running_command_snapshot = 4` means it is still running and its `command_id` is the handle for every follow-up tool; `terminal_busy = 7` (`TerminalBusy{running_command_id}`) means another long-running block is active and nothing was run (`app/src/ai/blocklist/action_model/execute/shell_command.rs:345-357`). `wait_until_complete` only affects pager handling (`shell_command.rs:358-365`; APN §5.1).

Snapshot extras worth rendering for the model (`attachment.proto:54-133`): `is_alt_screen_active = 4` (a TUI/pager owns the screen), `is_preempted = 5` (a wait ended early; "the server should inform the agent that the command is still running", `attachment.proto:72-82`), `activity = 6` (`LongRunningShellCommandActivity{ since_last_activity = 1 (Duration), process = 2 { cpu_time_delta_ms = 1, state = 2 (STATE_UNSPECIFIED 0 .. STATE_ZOMBIE 6), live_process_count = 3, io_write_bytes_delta = 4 } }`), filled when `LrcActivitySignal` is on (`shell_command.rs:1280-1282`; cargo default `app/Cargo.toml:600`: **on**, non-wasm). `cursor = 2` is the marker string inserted in `output` (APN U1: `<|cursor|>`).

### 2.2 Writing to a running command: `WriteToLongRunningShellCommand`

`write_to_long_running_shell_command = 13` (`task.proto:623`), `ToolType 10`, always in `supported_tools` (`app/src/ai/agent/api/impl.rs:247`). Message `task.proto:689-718`:

| Field | Meaning |
|---|---|
| `input = 1` (`bytes`) | exact bytes for the PTY |
| `mode = 2` | `Mode{ oneof mode { Empty raw = 1; Empty line = 2; Empty block = 3; } }` |
| `command_id = 3` | from the snapshot |

Client encoding (`crates/ai/src/agent/action/mod.rs:826-873`; mode conversion `crates/ai/src/agent/action/convert.rs:43-69`):

- `mode` unset or `Mode{mode: None}` means **Raw** (`convert.rs:48`, `:66`).
- `Raw`: bytes as is. Control keys are just bytes: Ctrl-C = `0x03`, Ctrl-D = `0x04`, Esc = `0x1b`, Enter = `\r`, arrows = `\x1b[A`.. (no key-name abstraction exists in the protocol).
- `Line`: prepends `0x01` (Ctrl-A, "beginning of line") and appends LF (CR on Windows) (`mod.rs:845-861`). Meant for REPLs/prompts; note the leading Ctrl-A is a literal byte that non-readline programs will see.
- `Block`: wraps in bracketed-paste markers when the program enabled bracketed paste, else raw (`mod.rs:862-871`).

Execution (`shell_command.rs:417-476`):

- Unknown `command_id`: synchronous `error{ command_not_found }` (`:420-429`).
- Block already finished: synchronous `command_finished` with the full output, nothing written (`:430-446`).
- Otherwise: marks the block "agent wrote", emits the write, then waits **200 ms** and returns a snapshot, or `command_finished` if it exited within that window (`:448-476`).

Permission (`shell_command.rs:250-286`): finished/missing block auto-runs; otherwise per profile `write_to_pty`: `AlwaysAllow` auto, `AskOnFirstWrite` auto after the first approved write to that block, `AlwaysAsk` always asks. **Default profile is `AlwaysAsk`** (`crates/cloud_object_models/src/ai_execution_profile.rs:402`), so every write needs approval unless the conversation is in auto-approve (`app/src/ai/blocklist/permissions.rs:492-505`). Notification text: "Warp Agent needs your permission to interact with a running shell command" (`app/src/terminal/view.rs:8105-8108`).

Result `WriteToLongRunningShellCommandResult` (`task.proto:1713-1719`; request 13, history 17): oneof `long_running_command_snapshot = 1`, `command_finished = 2`, `error = 3` (`ShellCommandError{ oneof type { Empty command_not_found = 1 } }`, `task.proto:2098-2104`). Built at `crates/ai/src/agent/action_result/convert.rs:238-294`. Cancel/reject: no result (`:276-277`).

Typical loop: `write{line "q"}` → snapshot after 200 ms → `read_shell_command_output{duration 5s}` or `{on_completion}` → `command_finished`.

### 2.3 Transferring control to the user: `TransferShellCommandControlToUser`

`transfer_shell_command_control_to_user = 31` (`task.proto:640-641`), message `task.proto:722`: `reason = 1`. `ToolType 28` is **only in `supported_cli_agent_tools`** (`Request.settings.supported_cli_agent_tools = 22`, `request.proto:477`; built at `app/src/ai/agent/api/impl.rs:315-343`, added when `TransferControlTool` is on, `impl.rs:324-326`; flag cargo default `app/Cargo.toml:673`: **on**). It is not in `supported_tools`, so by contract it is for CLI-subagent tasks only.

Client: never auto-executes (`shell_command.rs:288`); if no active long-running block, sync `error{command_not_found}` (`:556-567`); otherwise hands control to the user and resolves when the user hands back or the command finishes (`:569-600`). Result `TransferShellCommandControlToUserResult` (`task.proto:1721-1727`; request 30, history 35): same three variants as §2.2. Built at `action_result/convert.rs:920-990`; cancel: no result.

### 2.4 "Full Terminal Use" and the CLI subagent

"Full Terminal Use" is the product name for the CLI subagent (docs link at `app/src/ai/agent_tips.rs:186`; a separate model tab `InlineModelSelectorTab::FullTerminalUse`, `app/src/terminal/input.rs:5460`, whose model goes to `Request.settings.model_config.cli_agent`, APN §5). It is **not a separate tool type**: it is a subtask created by `Subagent{ cli = 3 { command_id = 1 } }` (`task.proto:934-950`) whose task uses `supported_cli_agent_tools` (§2.3; list: `WRITE_TO_LONG_RUNNING_SHELL_COMMAND, READ_SHELL_COMMAND_OUTPUT, GREP, FILE_GLOB, FILE_GLOB_V2, TRANSFER_SHELL_COMMAND_CONTROL_TO_USER, READ_FILES, SEARCH_CODEBASE` for a local session, `impl.rs:315-343`).

How the client starts one on its own: when the user submits a query while a long-running command that the agent is **not** monitoring is active, the client creates an optimistic CLI subtask (`app/src/ai/blocklist/controller.rs:1466-1475`, `app/src/ai/agent/conversation.rs:3857-3871`) and sends the query as **`user_inputs.inputs[].cli_agent_user_query = 3`** (`request.proto:127`): `CLIAgentUserQuery{ user_query = 1, running_command = 2 (RunningShellCommand{ command = 1, snapshot = 2 }, attachment.proto:48-51), run_shell_command_tool_call_id = 3 }` (`request.proto:96-118`; built at `app/src/ai/agent/api/convert_to.rs:363-404`; detection `controller.rs:4842-4848`). The client expects the server's next `create_task` with a parent to upgrade that optimistic subtask (`conversation.rs:2949-2997`). The same input type is used for the injected "Exit the running shell command" follow-up with `intended_agent = AGENT_TYPE_CLI` (`controller.rs:2397-2417`).

Today the server answers `cli_agent_user_query` as unsupported (§Baseline). Minimal support without subagents: treat it as a user query on the root task, append the snapshot as context, and let the model use `write_to_long_running_shell_command`/`read_shell_command_output` with the snapshot's `command_id`. Whether the client tolerates never receiving the CLI `create_task` for its optimistic subtask is UNKNOWN U2.

---

## 3. Plans/documents, todos, ask-user, subagents

### 3.1 Plans: `CreateDocuments`, `EditDocuments`, `ReadDocuments`

No flag gates these; all three are always in `supported_tools` (`impl.rs:249-251`). The `/plan` command sends `UserQuery.mode = UserQueryMode{ plan = 1 }` (`task.proto:2152-2159`; `app/src/ai/agent/mod.rs:2954`, `:2972`; `app/src/ai/agent/api/convert_to.rs:552`): the server is expected to respond with a plan via `create_documents`. `Request.settings.planning_enabled` is always `true` from this client (`app/src/ai/agent/api.rs:450`).

**Create**: `create_documents = 22` (`task.proto:632`), message `task.proto:994-1002`: `new_documents = 1` repeated `NewDocument{ content = 1, title = 2 }`. Empty title becomes "Planning document" (`crates/ai/src/agent/action/convert.rs:374-391`, `crates/ai/src/document.rs:2`).

- Auto-executed, no approval (`app/src/ai/blocklist/action_model/execute/create_documents.rs:34-41`).
- Creates a client-side AI document with a fresh UUID v4 (`crates/ai/src/document.rs:5-11`), adds a plan artifact to the conversation, and returns the content **as the editor normalised it** (extra newlines removed) (`create_documents.rs:60-138`).
- **Rendering**: a plan card in the AI block (`app/src/ai/blocklist/block/view_impl/output.rs:766-777`, `maybe_render_document`), and the first document auto-opens in a document pane. If the tool call is streamed in (via `update_task_message` with mask `tool_call`, APN §3), the client creates the document and opens the pane while streaming (`app/src/ai/blocklist/block.rs:2188-2193`, `:3893-3958`); otherwise on execution.
- **Warp Drive autosync**: if the profile's `autosync_plans_to_warp_drive` is true, which is the default (`crates/cloud_object_models/src/ai_execution_profile.rs:417`), the client creates a plan folder and a notebook in Drive (`create_documents.rs:100-107`; `app/src/ai/document/ai_document_model.rs:255-293`). In the login-free build that goes to the companion server's Drive implementation (UNKNOWN U5).

Result `CreateDocumentsResult` (`task.proto:1874-1883`; request 21, history 26): `success{ created_documents[]: DocumentContent }` or `error{message}`. `DocumentContent` (`document_content.proto:49-53`): `document_id = 1` (UUID string), `content = 2`, `line_range = 3` (`FileContentLineRange`, unset = whole). Built at `crates/ai/src/agent/action_result/convert.rs:766-799`. Cancel: no result.

**Edit**: `edit_documents = 21` (`task.proto:631`), message `task.proto:981-991`: `diffs = 1` repeated `DocumentDiff{ document_id = 1, search = 2, replace = 3 }`.

- **A `document_id` that is not a UUID is silently dropped** at conversion (`crates/ai/src/agent/action/convert.rs:354-372`, `filter_map(... AIDocumentId::try_from ... .ok())`); if every id is bad the call succeeds with no updates.
- Auto-executed (same pattern as create). Matching uses the same fuzzy search/replace as file edits (`ai::diff_validation::fuzzy_match_diffs`, `app/src/ai/blocklist/action_model/execute/edit_documents.rs:64-74`). Any failure fails the whole call with no partial application; messages: "Document {id} does not exist.", "Could not apply diff to document {id}: content mismatch", "Changes to document {id} were already made" (`edit_documents.rs:51-108`).
- Each successful call creates a new document version with source `Agent` (`edit_documents.rs:111-130`).

Result `EditDocumentsResult` (`task.proto:1862-1871`; request 20, history 25): `success{ updated_documents[]: DocumentContent }` (full new content) or `error{message}` (`action_result/convert.rs:730-763`).

**Read**: `read_documents = 20` (`task.proto:630`), message `task.proto:971-978`: `documents = 1` repeated `Document{ document_id = 1, line_ranges = 2 }`. Invalid UUIDs dropped (`convert.rs:342-352`); **`line_ranges` is ignored**, the whole document is returned (`app/src/ai/blocklist/action_model/execute/read_documents.rs:96-106`). Missing documents are hydrated from Drive, else `error{"Document(s) not found: ..."}` (`read_documents.rs:44-78`). Result `ReadDocumentsResult` (`task.proto:1850-1859`; request 19, history 24).

The user can edit the plan in its pane; the agent sees the edits only by calling `read_documents` (no push of user edits was found).

### 3.2 `SuggestPlan` / `SuggestCreatePlan`: do not send

`suggest_plan = 7` (`task.proto:823-828`: `summary = 1`, `proposed_tasks = 2` repeated `Task`) and `suggest_create_plan = 8` (`task.proto:831`, empty) exist in the proto, but the client's tool conversion has no arm for them and returns `ToolToAIAgentActionError::UnexpectedTool` (`app/src/ai/agent/api/convert_from.rs:818`), which fails the `add_messages_to_task` action. Their `ToolType`s (4, 5) are never in `supported_tools` (`impl.rs:235-313`). Results `SuggestPlanResult` (`task.proto:1590-1603`) and `SuggestCreatePlanResult` (`task.proto:1587`) can therefore never arrive.

### 3.3 Todos: `Message.update_todos`

Not a tool call: a message variant the server adds to a task, `Message.update_todos = 10` (`task.proto:353`), `UpdateTodos{ oneof operation { CreateTodoList create_todo_list = 1; UpdatePendingTodos update_pending_todos = 2; MarkTodosCompleted mark_todos_completed = 3; } }` (`task.proto:1339-1345`). Payloads (`todo.proto:12-35`):

| Message | Fields |
|---|---|
| `TodoItem` | `id = 1` (any string), `title = 2`, `description = 3` |
| `CreateTodoList` | `initial_todos = 1` repeated `TodoItem` |
| `UpdatePendingTodos` | `updated_pending_todos = 1` repeated `TodoItem` (replaces the pending list; completed items are kept) |
| `MarkTodosCompleted` | `todo_ids = 1` repeated string |

Client state (`app/src/ai/agent/conversation.rs:4813-4846`, `app/src/ai/agent/todos/mod.rs:5-89`): a conversation holds a stack of lists; `create_todo_list` pushes a new list (all pending); `update_pending_todos` replaces the last list's pending items; `mark_todos_completed` moves matching ids from pending to completed (unknown ids ignored). The first pending item is "in progress" (`todos/mod.rs:42-44`). State is applied when the `add_messages_to_task` action is processed (`conversation.rs:3136-3150`), before the message is converted for display, and is replayed from history on restore (`app/src/ai/agent/task.rs:961-966`).

Rendering: the block shows the list (`app/src/ai/blocklist/block/view_impl/output.rs:722-735`, `view_impl/todos.rs:27-150`); `mark_todos_completed` renders the newly completed items; an empty `todo_ids` renders nothing (`app/src/ai/agent/api/convert_from.rs:329-411`).

Request side: the client always sends `Request.settings.supports_todos_ui = true` (`request.proto:443`, `impl.rs:90`). Nothing comes back: the list exists only in the task history the server wrote. For the model, the plan is to expose functions (for example `todo_write`) that the server turns into an `update_todos` message plus a synthetic tool result in its own history (a provider needs a tool result for every call; the server can keep that pairing in `Message.server_message_data`, APN §4).

### 3.4 Ask the user: `AskUserQuestion`

`ask_user_question = 32` (`task.proto:642`), `ToolType 29`. Sent in `supported_tools` when `FeatureFlag::AskUserQuestion` is on and the profile setting is not `Never` (`impl.rs:308-310`, `app/src/ai/agent/api.rs:409-411`). Flag: cargo `ask_user_question` default (`app/src/features.rs:428-429`, `app/Cargo.toml:622`): **on**. Default setting: `AlwaysAsk` (`ai_execution_profile.rs:404`).

Message (`task.proto:2322-2345`):

```
AskUserQuestion { repeated Question questions = 1; }
  Question { string question_id = 1; string question = 2; oneof question_type { MultipleChoice multiple_choice = 3; } }
  MultipleChoice { repeated Option options = 1; int32 recommended_option_index = 2; bool is_multiselect = 3; bool supports_other = 4; }
  Option { string label = 1; }
```

Client conversion (`app/src/ai/agent/api/convert_from.rs:799-806`, `:960-989`):

- A question without `multiple_choice` is **dropped** (`:963-965`). Free text = `multiple_choice` with `supports_other = true` (with or without options; zero options untested, UNKNOWN U4).
- `recommended_option_index`: "Server sends -1 when there is no recommendation" (`:967-970`); the proto default 0 marks the first option recommended. Out-of-range is ignored.
- `question_id` is echoed back; use unique ids.

Execution (`app/src/ai/blocklist/action_model/execute/ask_user_question.rs`): if the user may not be asked (`can_ask_user_question` false: setting `Never`, or `AskExceptInAutoApprove` while the conversation auto-approves, `app/src/ai/blocklist/permissions.rs:1246-1260`), it returns at once with every question **skipped**. Otherwise it renders an inline question card (`app/src/ai/blocklist/inline_action/ask_user_question_view.rs`: numbered option buttons, an "Other..." button with a "Type your answer and press Enter" input when `supports_other`, `:461-526`, `:536-547`) and waits for the user.

Result `AskUserQuestionResult` (`task.proto:2348-2372`; request `ask_user_question = 31`, history `= 36`):

```
oneof result { Success success = 1; Error error = 2; }
  Success { repeated AnswerItem answers = 1; }
  AnswerItem { string question_id = 1; oneof answer { MultipleChoiceAnswer multiple_choice = 2; Empty skipped = 3; } }
  MultipleChoiceAnswer { repeated string selected_options = 1; string other_text = 2; }
  Error { string message = 1; }
```

- `selected_options` are the option **labels**, in option order (`crates/ai/src/agent/ask_user_question_session.rs:519-527`).
- A question with neither a selection nor other text is `skipped` (`:530-533`).
- **User cancel produces `error{ message: "Cancelled by user" }`**, a real result, unlike other tools (`crates/ai/src/agent/action_result/convert.rs:1465-1469`). Auto-skip produces `success` with every answer `skipped` (`:1446-1458`).

### 3.5 Subagents: `Subagent` tool call plus `create_task`

`subagent = 19` (`task.proto:629`), `ToolType SUBAGENT = 16` always in `supported_tools` (`impl.rs:246`). Message `task.proto:934-968`: `task_id = 1`, `payload = 2` (opaque string), oneof `metadata { CLISubagent cli = 3 {command_id = 1}; Empty research = 4; Empty advice = 5; Empty computer_use = 6; Empty summarization = 7; ConversationSearchMetadata conversation_search = 8 {query = 1, oneof target {conversation_id = 2, agent_run_id = 3}}; Empty warp_documentation_search = 9; }`.

What the client does with it:

- It is **not an action**: conversion yields `MaybeAIAgentAction::Subagent(SubagentCall{task_id, subagent_type})` (`app/src/ai/agent/api/convert_from.rs:733-776`), rendered as a subagent message, never executed, never answered by the client.
- The child conversation is a task: the server sends `create_task{ task{ id: S, dependencies{ parent_task_id: P } } }`. The client builds the subtask from the parent's source and looks up the parent's `Subagent` call whose `task_id == S` to attach `subagent_params` (`app/src/ai/agent/task.rs:252-263`; creation path `app/src/ai/agent/conversation.rs:2949-3075`). So **the parent's `tool_call{subagent{task_id: S}}` message must be added before `create_task`**. Subtask exchanges are shown in the block list only for advice, computer-use and conversation-search subagents' initial exchange (`conversation.rs:3035-3042`); conversation-search gets a dedicated running/check/cancel row (`app/src/ai/blocklist/block/view_impl/output.rs:977-1010`). Rendering for research/summarization/unspecified metadata: UNKNOWN U3.
- Finishing: the server adds `tool_call_result{ tool_call_id: <the Subagent call's id>, subagent{ payload = 1 } }` (`Message.ToolCallResult.SubagentResult`, `task.proto:1302`, `:1329`) to the parent. There is **no request-side subagent result** (`request.proto:190-228`). A subtask counts as finished when its parent holds that result (`conversation.rs:3901-3925`).
- Requests: `task_context.tasks` carries the root and every subtask whose Subagent call has no result yet (`app/src/ai/agent/linearization.rs:15-71`). Tool results arrive in `user_inputs` by `tool_call_id` only; the server must route echoes to the task that issued the call (no task id in the input).
- While any subtask is unfinished, orchestration events are not piggy-backed onto follow-ups (`conversation.rs:3927-3947`), irrelevant here.

Recommendation: not needed for the remaining tools; the CLI variant is only useful together with §2.4.

---

## 4. Every other tool in the oneof

Full oneof: `task.proto:610-648`; `ToolType`: `task.proto:2112-2150`; client dispatch: `app/src/ai/agent/api/convert_from.rs:636-818`; executor dispatch: `app/src/ai/blocklist/action_model/execute.rs:725-860`. "Sent" as in §5.1.

| Field (no.) | ToolType | What it is | Sent? | Local? | Recommendation |
|---|---|---|---|---|---|
| `search_codebase = 3` | 1 | Semantic search of an indexed codebase: `query = 1`, `path_filters = 2`, `codebase_path = 3` (`task.proto:740-746`). Result `SearchCodebaseResult{ success{files[]: FileContent} = 1, error = 2 }` (`task.proto:1547-1556`). Executor uses `GetRelevantFilesController` (`execute/search_codebase.rs:26-60`), which depends on codebase indexing/embeddings. | yes (local) | no (Warp embeddings; U7) | unavailable |
| `server = 4` | (none) | Opaque server-resolved call, `payload = 1` (`task.proto:657-659`); client ignores it (`convert_from.rs:809-811`); result `server{serialized_result}` history-only (`task.proto:1325-1327`). | n/a | n/a | optional bookkeeping only |
| `file_glob = 10` | 7 | Deprecated name search; use `file_glob_v2` (APN §5.5). | yes | yes | not needed |
| `suggest_new_conversation = 14` | 11 | Offers to branch a new conversation at `message_id = 1` (`task.proto:724-727`). Never auto-runs (`execute/suggest_new_conversation.rs:31-37`); result `accepted{message_id} = 1` / `rejected = 2` (`task.proto:1729-1738`); dismissed: no result. | yes | yes | optional later |
| `suggest_prompt = 16` | 13 | Prompt chip (`prompt_chip{prompt, label}`) or legacy banner (`task.proto:897-926`). The chip UI exists only with `PromptSuggestionsViaMAA` (`execute/suggest_prompt.rs:53-61`), which is **off** (cargo feature not default); the action still waits for a result (`:64-73`), so it may hang (U6). | yes | yes | do not send |
| `open_code_review = 17` | 14 | Opens the code review pane; sync empty result `open_code_review{}` (`execute.rs:738-741`, `task.proto:1844`). | yes | yes | optional |
| `init_project = 18` | 15 | Starts the client's project-init flow; sync empty result (`execute.rs:734-737`, `task.proto:1847`). | yes | yes (U8) | optional |
| `use_computer = 24` | 21 | Mouse/keyboard/screenshot actions (`task.proto:1065-1152`). Requires `computer_use_enabled` = `AgentModeComputerUse` (on) && setting && (`LocalComputerUse` (dogfood, off) or cloud agent) (`app/src/ai/agent/api.rs:396-402`, `impl.rs:286-293`). | no | — | unavailable |
| `request_computer_use = 27` | 24 | Permission request for computer use (`task.proto:1156-1162`). Same gate. | no | — | unavailable |
| `start_recording = 37`, `stop_recording = 38` | 34, 35 | Video of computer use (`task.proto:1167-1209`); needs computer use and `video_recording_enabled()` (`impl.rs:290-292`). | no | — | unavailable |
| `insert_review_comments = 25` | 22 | Inserts GitHub-style review comments into the code review pane (`task.proto:1018-1050`); sync `success` (`execute.rs:742-758`); result `task.proto:1894-1904`. | yes | yes | optional |
| `read_skill = 26` | 23 | Reads a `SKILL.md` by `skill_path = 1` or `bundled_skill_id = 2`, `name = 3` (`task.proto:1053-1063`); auto-runs (`execute/read_skill.rs:21-28`); missing reference fails conversion (`convert_from.rs:58-68`); result `success{content: FileContent}` / `error` (`task.proto:1946-1958`). Skills are listed in `InputContext.updated_skills_context` (`input_context.proto:26-27`, `:149-151`; `SkillDescriptor`, `skill.proto:13-25`), sent **only when the set changes**. Gate `ListSkills` (`impl.rs:297-299`; cargo default `app/Cargo.toml:620`: on). | yes | yes | candidate (local, cheap) |
| `fetch_conversation = 28` | 25 | Loads another conversation by server id and writes it as YAML, returns `success{directory_path = 2}` (`task.proto:652-655`, `:2081-2096`; `execute/fetch_conversation.rs:30-110`). Gate `ConversationsAsContext` (`impl.rs:255-257`; cargo default `:660`: on). Local conversations may load without cloud (U9). | yes | partly | unavailable for now |
| `send_message_to_agent = 30` | 27 | Message to other agent runs: `addresses = 1`, `subject = 2`, `message = 3` (`task.proto:2296-2305`). Executor posts to the public API `agent/messages` (`execute/send_message.rs:70-115`; `app/src/server/server_api/ai.rs:4032`). | yes (orchestration on) | no | unavailable |
| `upload_file_artifact = 34` | 31 | Uploads a local file as a conversation artifact (`task.proto:2375-2395`); `file.file_path` required or conversion fails (`crates/ai/src/agent/action/convert.rs:145-158`); executor uses `FileArtifactUploader` against the server API (`execute/upload_artifact.rs:144-166`). Gate `ArtifactCommand` + local session (`impl.rs:267-269`; cargo default `:593`: on). | yes (local) | no | unavailable |
| `run_agents = 35` | 32 | Launch child agents, local or remote (`task.proto:2179-2244`); result `run_agents_result` (request 34, history 39): `launched{agents[]} = 1`, `denied{reason} = 2`, `failure{error} = 3` (`task.proto:2247-2293`). Sent when `orchestration_enabled` = AI enabled && profile `run_agents` not `NeverAllow` (default `AlwaysAsk`) && local session (`app/src/ai/agent/api.rs:413-420`; `ai_execution_profile.rs:123-152`, `:405`). Children run in hidden panes and the launch path refers to server-side runs (`app/src/terminal/view.rs:8065-8075`; U10). | yes | no | unavailable |
| `wait_for_events = 36` | 33 | Parent waits for child events, `idle_timeout_seconds = 1`, `run_ids = 2` (`task.proto:1259-1266`); client watchdog (default 30 min, `execute/wait_for_events.rs:22-35`), empty result (`task.proto:2397`). Useful only with `run_agents`. | yes | yes (timer) | unavailable |
| `transfer_shell_command_control_to_user = 31` | 28 | §2.3 | CLI tasks only | yes | defer |
| `subagent = 19` | 16 | §3.5 | yes | n/a | defer |

`denied_by_hook = 38/43` is a result variant valid for **any** tool: a client-side agent hook refused the call; `DeniedByHook{ reason = 1 }` "shown to the model" (`task.proto:1754-1758`; produced at `app/src/ai/blocklist/action_model/execute.rs:669-686`). The server should render it for every tool (today it falls into "cannot read yet", `render.rs:33-36`).

Unknown/unset `tool`: `MissingTool`, fails the action (APN §5). `UnexpectedTool`: `suggest_plan`, `suggest_create_plan` (§3.2).

---

## 5. Gating summary

### 5.1 `supported_tools` the login-free client actually sends

From `app/src/ai/agent/api/impl.rs:235-313` with the flag states above, local session, default profile:

- always: `GREP, FILE_GLOB, FILE_GLOB_V2, READ_MCP_RESOURCE, CALL_MCP_TOOL, INIT_PROJECT, OPEN_CODE_REVIEW, RUN_SHELL_COMMAND, SUGGEST_NEW_CONVERSATION, SUBAGENT, WRITE_TO_LONG_RUNNING_SHELL_COMMAND, READ_SHELL_COMMAND_OUTPUT, READ_DOCUMENTS, CREATE_DOCUMENTS, EDIT_DOCUMENTS, SUGGEST_PROMPT` (`:236-253`), `INSERT_REVIEW_COMMENTS` (`:295`);
- `FETCH_CONVERSATION` (`ConversationsAsContext` on, `:255-257`);
- local session: `READ_FILES, APPLY_FILE_DIFFS, SEARCH_CODEBASE`, plus `UPLOAD_FILE_ARTIFACT` (`ArtifactCommand` on) (`:260-270`); remote session with a known host: `READ_FILES, APPLY_FILE_DIFFS` only (`SEARCH_CODEBASE` there needs `RemoteCodebaseIndexing`, which is dogfood-only, `crates/warp_features/src/lib.rs:1099`, so it is not added) (`:271-280`); plain SSH: none of these (`:281-283`);
- `READ_SKILL` (`ListSkills` on, `:297-299`);
- `RUN_AGENTS, SEND_MESSAGE_TO_AGENT, WAIT_FOR_EVENTS` when `orchestration_enabled` (`:301-306`) — true by default in a local session (§4);
- `ASK_USER_QUESTION` (flag on and setting not `Never`, `:308-310`);
- never in this build: `USE_COMPUTER, REQUEST_COMPUTER_USE, START_RECORDING, STOP_RECORDING` (`:286-293`, computer use off), `SUGGEST_PLAN, SUGGEST_CREATE_PLAN, TRANSFER_SHELL_COMMAND_CONTROL_TO_USER`.

The list is per request and depends on user settings (`ask_user_question = Never`, `run_agents = NeverAllow` remove those tools). `supported_tools_override` replaces the list only for passive-suggestion requests (`app/src/ai/blocklist/controller.rs:3227-3251`, `impl.rs:21-26`).

### 5.2 Request capability flags relevant to these tools (`impl.rs:71-122`)

`supports_long_running_commands = true` (`request.proto:426-432`), `supports_todos_ui = true` (`request.proto:443`), `supports_started_child_task_message = true` (`:454`), `supports_suggest_prompt = true` (`:457`, despite §4), `supports_research_agent` from the private preference `ResearchAgentEnabled` (`app/src/ai/agent/api.rs:388-394`, default false), `supports_orchestration_v2 = orchestration_enabled` (`impl.rs:109`, `:231-233`), `supports_orchestration_runners = false` (`CloudAgentRunners` is locally disabled, `crates/warp_features/src/lib.rs:1171`), `supports_background_computer_use` (`BackgroundComputerUse` not default), `supported_cli_agent_tools` (§2.3), `autonomy_level` `SUPERVISED` unless the app runs autonomously (`api.rs:373-378`; `UNSUPERVISED` means "No user is available to answer questions", `request.proto:753-759`, so do not offer `ask_user_question` then).

### 5.3 Flag table

| Flag | Gates | Source | Login-free state |
|---|---|---|---|
| `McpServer` | MCP v0 | `features.rs:180-181`, `Cargo.toml:545` | on |
| `MCPGroupedServerContext` | grouped `mcp_context.servers`, `server_id` parsing | `features.rs:330-331`, `Cargo.toml:601` | on |
| `FileBasedMcp` | `.mcp.json` servers | `features.rs:310-311`, `Cargo.toml:655` | on |
| `McpOauth` | MCP OAuth | `features.rs:308-309`, `Cargo.toml:579` | on |
| `FactoryMcp`, `PreviewUrlsMcp` | Warp-hosted MCP | `lib.rs:1197-1198` (LOCAL_BUILD_DISABLED) | off |
| `McpJsonTreeView` | MCP JSON tree UI | `lib.rs:1107` (dogfood) | off |
| `LrcActivitySignal` | snapshot `activity` | `features.rs:68-69`, `Cargo.toml:600` | on |
| `TransferControlTool` | `TRANSFER_...` in CLI tools | `features.rs:504-505`, `Cargo.toml:673` | on |
| `SharedSessionWriteToLongRunningCommands` | shared-session writes | `lib.rs:1153` (LOCAL_BUILD_DISABLED) | off (irrelevant) |
| `AskUserQuestion` | `ASK_USER_QUESTION` | `features.rs:428-429`, `Cargo.toml:622` | on |
| `ConversationsAsContext` | `FETCH_CONVERSATION` | `features.rs:456-457`, `Cargo.toml:660` | on |
| `ArtifactCommand` | `UPLOAD_FILE_ARTIFACT` | `features.rs:96-97`, `Cargo.toml:593` | on |
| `ListSkills`, `BundledSkills` | `READ_SKILL`, `supports_bundled_skills` | `features.rs:424-425`, `:440-441`; `Cargo.toml:620`, `:623` | on |
| `AgentModeComputerUse` | computer use (needs also `LocalComputerUse`) | `features.rs:376-377`, `Cargo.toml:628` | on |
| `LocalComputerUse` | local computer use | `features.rs:378-379` (not default), `lib.rs:1079` (dogfood) | off |
| `MultiLevelOrchestration` | children running their own `run_agents` | `lib.rs:1105` (dogfood); used at `execute/run_agents.rs:731` | off |
| `CloudAgentRunners` | orchestration runners | `lib.rs:1171` (LOCAL_BUILD_DISABLED) | off |
| `SyncAmbientPlans` | plan autosync for cloud profiles | `lib.rs:1159` (LOCAL_BUILD_DISABLED) | off (local profile autosync is a setting, §3.1) |
| `PromptSuggestionsViaMAA` | `suggest_prompt` chip UI | `features.rs:140-141` (not default) | off |
| `AgentDecidesCommandExecution` | `is_risky` auto-run (APN §5.1) | `features.rs:224-225`, `Cargo.toml:560` | on |

No flag gates documents, todos, subagents, `write_to_long_running_shell_command` or `read_shell_command_output`.

### 5.4 Client-side validation that rejects a malformed call

Fails the whole `add_messages_to_task` action (conversion error, `convert_from.rs:243`, `task.rs:957-958`):

- `tool` unset (`MissingTool`, `convert_from.rs:646-648`); `suggest_plan`/`suggest_create_plan`/any unmatched variant (`UnexpectedTool`, `:818`);
- `call_mcp_tool` without `args` (`crates/ai/src/agent/action/convert.rs:248-251`) or with args that do not convert to JSON (`:253-257`);
- `read_skill` without a usable `skill_reference` (`convert_from.rs:58-68`);
- `upload_file_artifact` with no/empty `file.file_path` (`action/convert.rs:149-152`);
- `use_computer` action errors (missing action type, coordinates, key, invalid wait, `action/convert.rs:421-500`, `:632-707`);
- `start_recording` conversion errors (`action/convert.rs:512-537`).

Silently degraded (no error):

- `edit_documents`/`read_documents` ids that are not UUIDs are dropped (`action/convert.rs:342-372`);
- `ask_user_question` questions without `multiple_choice` are dropped (`convert_from.rs:963-965`); `recommended_option_index` out of range ignored (`:968-970`);
- `suggest_prompt` with no display mode becomes "no client representation" (`convert_from.rs:694-699`);
- `write_to_long_running_shell_command` without `mode` is Raw (`action/convert.rs:48`, `:66`);
- `read_mcp_resource.server_id` ignored (§1.5); `read_shell_command_output.duration` sub-second part ignored (APN §5.1);
- `subagent` with an empty `task_id` is not tracked as a subtask (`linearization.rs:52-54`).

Errors returned as tool results (the model sees them): unknown command id (`command_not_found`), MCP server/tool/resource not found, document not found/mismatch (§1-§3).

---

## 6. Implementation notes for the plan (derived, not new facts)

- Echo every new result type into history exactly like the existing ones; `rewrap_result` already covers every variant (`server/src/agent/tools/results.rs:42-78`). Only `render_result` needs new arms: `call_mcp_tool`, `read_mcp_resource`, `write_to_long_running_shell_command`, `create_documents`, `edit_documents`, `read_documents`, `ask_user_question`, `denied_by_hook`.
- `call_name_and_arguments`/`call_name` (`server/src/agent/tools.rs:522-603`) need arms for each new call so history converts back to the same function names; MCP calls need the reverse mapping from `(server_id, name)` to the function name the model was given, which must be stable across requests (the server is stateless, APN §0).
- Todos need no client round trip, but the provider needs a tool result for the model's todo call. There is no `update_todos` result variant, so the server either writes a history-side `tool_call_result{ server{ serialized_result } }` (`task.proto:1284`, `:1325-1327`) next to the `update_todos` message, or keeps the pairing in `server_message_data` and synthesises the tool message when converting history. Both are invisible in the client (`ToolCallResult` messages have no client representation, `convert_from.rs:595-607`). Which is cleaner is a plan decision.
- Offer a tool only if both the server allowlist and `supported_tools` include it; drop `ask_user_question` under `UNSUPERVISED`.

---

## UNKNOWN

1. **U1 MCP permission under `AgentDecides`.** Whether `can_use_mcp_server` (used by both `can_call_mcp_tool` and `can_read_mcp_resource`) auto-runs MCP calls and resource reads by default. Read `can_use_mcp_server` in `app/src/ai/blocklist/permissions.rs`, or run one MCP call and one resource read with a default profile and see whether an approval prompt appears.
2. **U2 `cli_agent_user_query` answered on the root task.** Whether the client copes when the server never sends the `create_task` that upgrades its optimistic CLI subtask (`conversation.rs:2949-2997`): does the conversation stay "subagent active" (`has_active_subagent`, `conversation.rs:3934-3947`) and does the next request carry a stray task? Experiment: start `sleep 60` via the agent, wait for the snapshot, type a follow-up, answer it on the root task, then check the next request's `task_context.tasks` and the UI.
3. **U3 Rendering of research/summarization/unspecified subagents.** Only advice, computer-use and conversation-search have explicit handling (`conversation.rs:3035-3042`, `output.rs:977`). Experiment: emit `subagent{research}` + `create_task` + subtask text + parent `subagent` result and screenshot.
4. **U4 `ask_user_question` with zero options and `supports_other = true`** as a free-text question. Experiment: send it and check the card shows only "Other..." and returns `other_text`.
5. **U5 Plan autosync to Drive.** With the default `autosync_plans_to_warp_drive = true`, `create_documents` creates a plan folder and notebook through the companion server's Drive GraphQL (`ai_document_model.rs:255-293`). Whether the server's Drive implementation accepts these and what the client does on failure. Experiment: create a plan, watch the server log for Drive mutations and the document's save status.
6. **U6 `suggest_prompt` with `PromptSuggestionsViaMAA` off.** The executor waits on a channel only the chip UI completes (`execute/suggest_prompt.rs:64-73`, `:85-88`); whether the conversation blocks. Experiment: send one `suggest_prompt{prompt_chip}` and watch whether a follow-up request is ever sent.
7. **U7 `search_codebase` without Warp services.** Whether codebase indexing/embedding works against the companion server at all. Read `app/src/ai/get_relevant_files/` and the indexing crates, or call it in a local repo.
8. **U8 `init_project` in the login-free build.** What `BlocklistAIActionExecutorEvent::InitProject` opens and whether it depends on Warp services. Read its handler in `app/src/terminal/view.rs` or try it.
9. **U9 `fetch_conversation` for local conversations.** Whether `load_conversation_by_server_token` finds a locally stored conversation without cloud (`execute/fetch_conversation.rs:40-43`). Experiment: call it with the current conversation id.
10. **U10 `run_agents` with `local` execution.** Whether a local child launch needs a Warp agent run (`view.rs:8068-8075` mentions a "server-side run") or works against the companion server with `metadata.parent_agent_id`. Read `app/src/ai/blocklist/action_model/execute/run_agents.rs:496-660` and the `Event::StartAgentConversation` handler; until settled, report unavailable.
11. **U11 `write_to_long_running_shell_command` UI on the root task.** U1 of APN covers reads; writes add an approval card ("needs your permission to interact with a running shell command") but the exact block rendering and the `AskOnFirstWrite` behaviour on the root task are unobserved. Experiment: run `python3 -q`, write `line "print(1)"`, then `raw "\x04"`, and screenshot each step.
