# Plan 2 protocol notes: what the patched Warp client expects from its server

Read-only source research. Nothing was built or run.

- Client: `/home/user/Tmp/warp-local/upstream` (branch `patched-terminal`, pin `4fe8cfc` + 6 patches). Paths below are relative to it unless absolute.
- Protos: `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/proto/apis/multi_agent/v1/` (checkout `c70916a`, the same rev the client pins in `Cargo.toml:358`). Cited as `request.proto:N` etc.
- Two third-party crates were not on disk; I downloaded the exact locked versions from crates.io (checksums match `Cargo.lock`) into `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/crates-src/` to read them: `aha-reqwest-eventsource 0.1.0` and `eventsource-stream 0.2.3`.
- Sections 7-10 come from a second pass whose longer working notes are in `docs/research/graphql-notes.md`.

"UNKNOWN" marks things the source does not settle; each says how to find out.

---

## 0. The ten facts most likely to break a from-scratch server

1. **The task history is server-authored.** The client never writes the user's query or a tool result into `Task.messages`. Only messages the server sends in `AddMessagesToTask`/`CreateTask` end up in the history the client sends back. A stateless server must therefore **echo every input** (user query, tool results) back as `Message`s in the same response, or the next request's history will not contain them (section 4).
2. **`CreateTask` exactly once per conversation**, when `Request.task_context.tasks` is empty. Sending a parentless `CreateTask` again removes the root task from the client's store and then fails (section 3, 11).
3. **`StreamInit` must be the first event**; client actions before it fail with `OutputNeverInitialized` (section 3).
4. **Tool calls run only after `StreamFinished{done}`**, and the results arrive in a new request (section 3b).
5. **A shell command that runs longer than 2 seconds does not return "finished"**. The client returns a `LongRunningShellCommandSnapshot` instead, and `wait_until_complete` does not change that. The server needs `ReadShellCommandOutput` (a sixth tool) to wait for completion (section 5.1).
6. **`RunShellCommand.is_risky` defaults to false, which the client reads as "the agent says this is safe"**; with the "agent decides" permission setting that auto-runs the command. Set `is_risky = true` and `is_read_only = false` unless you mean otherwise (section 5.1).
7. **Base64 is URL-safe with padding.** Standard alphabet or missing `=` fails decoding (section 2).
8. **Non-200 or a wrong `Content-Type` is an error, and most errors are retried up to 3 times** with the same request (section 2).
9. **Cancelled tool calls produce no result at all**, so history can contain a tool call without a result. OpenAI-compatible providers reject that; the server must synthesise one (section 4).
10. **Grep results carry only file paths and line numbers**, not the matching text (section 5.4).

---

## 1. Agent request transport

`crates/warp_multi_agent_client/src/lib.rs:58-141` is the whole client.

**URL.** `lib.rs:152-167`:

```rust
format!("{}/{}/{}", ChannelState::server_root_url(),
    if cfg!(feature = "agent_mode_evals") { "agent-mode-evals" } else { "ai" },
    if is_passive { "passive-suggestions" } else { "multi-agent" })
```

So `POST {server_root}/ai/multi-agent`, and `POST {server_root}/ai/passive-suggestions` when `request.input.type` is `GeneratePassiveSuggestions` (`lib.rs:143-150`). Same body and response format for both. The root URL is concatenated as is (`crates/warp_core/src/channel/state.rs:381-389`); I found no trailing-slash trimming, so tolerate `//ai/multi-agent`.

U7, observed 2026-12-19 (patched build 0001-0007, `scripts/e2e-agent.sh` with `WARP_SERVER_ROOT_URL=http://127.0.0.1:8787/`, server run under `strace -e trace=recvfrom,read`): **the trailing slash is not trimmed.** Every request line the server read had a doubled slash, the agent endpoint and GraphQL alike:

```
"POST //graphql/v2?op=GetRequestLimitInfo HTTP
"POST //ai/multi-agent HTTP
```

In that same run, because the server collapses repeated slashes before routing, the whole conversation still worked (both `agent_request` lines logged, `e2e-agent: ok`). The server must keep that normalisation. (That run's strace log, `build/server-strace.log`, was later overwritten by another experiment; the lines above and the Task 4 report are the remaining record.)

**Method and body.** `lib.rs:71-75`: `.post(url).proto(request)`. `crates/http_client/src/lib.rs:517-532`:

```rust
pub fn proto<T: prost::Message>(self, proto: &T) -> RequestBuilder<'a> {
    let bytes = proto.encode_to_vec();
    ... .header(CONTENT_TYPE, HeaderValue::from_static("application/x-protobuf")).body(bytes)
```

Yes: the body is the raw protobuf encoding of `warp.multi_agent.v1.Request`. No length prefix, no base64, no compression.

**Headers.**

| Header | Value | Source |
|---|---|---|
| `Content-Type` | `application/x-protobuf` | `crates/http_client/src/lib.rs:524-527` |
| `Accept` | `text/event-stream` | `aha-reqwest-eventsource-0.1.0/src/event_source.rs:69-72` |
| `Authorization` | `Bearer <token>` when the credential yields one | `lib.rs:64-78`; login-free build takes it from `WARP_LOCAL_TOKEN` (`crates/warp_server_auth/src/credentials.rs:85-97`). No token set means no header. |
| `X-Warp-Client-ID` | if `execution_mode::current_client_id()` is set | `crates/http_client/src/lib.rs:321-323` |
| `X-Warp-Client-Version` | if `ChannelState::app_version()` is set | `:326-328` |
| `X-Warp-OS-Category`, `X-Warp-OS-Name`, `X-Warp-OS-Version`, `X-Warp-OS-Linux-Kernel-Version` | OS info, when available | `:360-389` |
| `X-Warp-Traceparent` | only with an active OpenTelemetry span (cloud agents) | `:391-396` |
| `X-Warp-Ambient-Workload-Token` | only inside an isolation platform; otherwise absent | `crates/warp_server_client/src/base_client.rs:414-446`, `:390-394` |
| `X-Warp-Team-Uid` | only when a team is in scope | `lib.rs:87-89` |
| `Last-Event-ID` | never in practice (only on eventsource-level retry, which Warp disables, section 2) | `event_source.rs:158-168` |

The server needs none of the `X-Warp-*` headers. There is no protocol-version header and no version negotiation on this endpoint.

No request timeout is set: `http_client::Client::new()` (`crates/http_client/src/lib.rs:142-159`) sets only HTTP/2 keep-alive options, and the agent call adds none. The client holds a "prevent sleep" guard while the stream is open (`lib.rs:75`).

## 2. Agent response transport

**Status and content type.** `aha-reqwest-eventsource-0.1.0/src/event_source.rs:118-150`:

```rust
fn check_response(response: Response) -> Result<Response, Error> {
    match response.status() {
        StatusCode::OK => {}
        status => { return Err(Error::InvalidStatusCode(status, response)); }
    }
    ... // Content-Type must parse as a mime with type "text" and subtype "event-stream"
```

Exactly `200`, and `Content-Type: text/event-stream` (parameters such as `; charset=utf-8` are fine). Anything else closes the stream with an error.

**Framing.** Standard SSE, parsed by `eventsource-stream 0.2.3`. The client takes every dispatched event regardless of its `event:` name (`lib.rs:98-106`: `Ok(Event::Message(message_event)) => Some(decode_response_event(&message_event.data))`). `id:` and `retry:` are harmless and unused. An event with an empty data buffer is not dispatched (`eventsource-stream-0.2.3/src/event_stream.rs:100`), so comment lines (`: keepalive`) are safe heartbeats.

**Data encoding.** `lib.rs:178-184`:

```rust
fn decode_response_event(data: &str) -> Result<warp_multi_agent_api::ResponseEvent, Error> {
    let decoded_data = BASE64_URL_SAFE.decode(data.trim_matches('"')).map_err(Error::Base64Decode)?;
    warp_multi_agent_api::ResponseEvent::decode(decoded_data.as_slice()).map_err(Error::ProtobufDecode)
}
```

- `BASE64_URL_SAFE` from `base64 0.22` (`Cargo.toml:130`): alphabet `-_`, **with `=` padding, and padding is required on decode**.
- Surrounding double quotes are stripped, so `data: "AAAA"` and `data: AAAA` both work (the test at `lib_tests.rs:47-55` uses the quoted form, which suggests Warp's server JSON-encodes the string).
- One `ResponseEvent` per SSE event. Do not split one base64 string over several `data:` lines: they are joined with `\n`, which is not valid base64.

Canonical frame: `data: <base64url-padded(ResponseEvent bytes)>\n\n`.

A decode failure of one event does not close the stream by itself; it is delivered as an error item (`lib.rs:101`), which the response-stream model treats like any other error (retry/resume/fail, below).

**End of stream.** The server sends `ResponseEvent{finished}` and then closes the body. A body that ends is turned into `Error::StreamEnded` by the eventsource and swallowed by Warp's wrapper (`crates/http_client/src/lib.rs:582-587`). If the body ends without a `finished` event having been seen, the client synthesises `AIApiError::UnexpectedEof` and goes into recovery (`app/src/ai/blocklist/controller/response_stream.rs:889-906`). `response.proto:27-29`: `finished` is "Sent exactly once as the final event".

**No eventsource-level reconnects.** Warp's wrapper calls `stream.close()` on the first error (`crates/http_client/src/lib.rs:571-576`), so the crate's built-in retry/`Last-Event-ID` never runs.

**Errors as the client sees them** (`app/src/server/server_api.rs:294-324`, `:275-290`):

| Server behaviour | Client error | Recoverable? (`:328-350`) |
|---|---|---|
| HTTP 429 with header `X-Warp-Error-Code: OUT_OF_CREDITS` (`server_api.rs:83-88`) | `QuotaLimit` (optional JSON body `{"userDisplayMessage": "..."}`, `:151-155`) | yes by default rule, shown as quota error |
| HTTP 429 otherwise | `ServerOverloaded` | yes |
| other non-200 | `ErrorStatus(status, body text)` | 5xx, 408, 429 yes; other 4xx no |
| connection failure / reset | `Transport` | yes (unless it carries a 4xx status) |
| 200 with wrong content type, invalid UTF-8, SSE parse error | `Stream{..}` | yes |
| bad base64 / bad protobuf | `Other(..)` | yes |
| body ends without `finished` | `UnexpectedEof` | yes |

**Recovery** (`response_stream.rs:36`, `:187-214`, `:494-550`):

- Budget: `MAX_RECOVERY_ATTEMPTS = 3` per request, shared by retries and resumes.
- No `ClientActions` event received yet on this attempt: the **same request is re-sent** after a jittered backoff (`app/src/server/retry_strategies.rs:115-139`: 500 ms, factor 2, jitter 0.3), or when connectivity returns if offline.
- At least one `ClientActions` event received: no re-send. After the stream ends, the controller sends a new request whose input is `ResumeConversation` (`request.proto:59`, `:259-260`), with metadata `is_auto_resume_after_error = true` in `Request.metadata.logging`. The server must be able to continue from history with no new user input.
- Not recoverable or budget spent: the exchange is marked failed and an error is rendered.

Consequence for the server: a deterministic failure (bad config, provider rejects the key) should be reported **in-band** as `StreamInit` + `StreamFinished{internal_error|invalid_api_key|llm_unavailable|...}` on a 200 stream, not as HTTP 500, or the client will send the same request three more times.

**In-band finish reasons** (`response.proto:61-72`; handling in `app/src/ai/blocklist/controller.rs:4520-4679`):

| `reason` | Client effect |
|---|---|
| `done` (or reason unset) | success; pending tool calls are queued |
| `other` | error "Response stream finished unexpectedly (with finish reason `Other`)." |
| `internal_error{message}` | error "Response stream finished unexpectedly with internal error: {message}" |
| `llm_unavailable` | error "The LLM is currently unavailable." |
| `context_window_exceeded`, `max_token_limit` | error "Input exceeded context window limit." |
| `quota_limit` | quota error UI |
| `invalid_api_key{provider, model_name}` | "invalid API key" error naming the provider |
| `chatgpt_subscription_error` | not relevant |

`StreamFinished.should_refresh_model_config = true` makes the client refresh workspace metadata (`controller.rs:4681-4685`); leave it false.

**Cancellation.** The user stopping a response drops the HTTP stream (`impl.rs:170-178`, `take_until(cancellation_rx)`). There is no cancel request; the server sees the connection close and should abort the provider call.

**After every finished stream** the client refreshes request usage (`controller.rs:4432-4434`, `refresh_request_usage_async`), i.e. one `GetRequestLimitInfo` GraphQL call per agent request (section 8).

## 3. Minimum valid event sequences

Reference inside the client: `app/src/ai/agent_sdk/driver/harness/acp/mapping.rs` synthesises these same events locally for external agents and says so (`:370-386`: "create the root task and echo the user's prompt, mirroring what the MAA server streams first"; `:389`: "Echoes a user prompt into the task, as the MAA server does for each request").

### Who generates which id

| Id | Generated by | Notes |
|---|---|---|
| conversation id | **server**, on the first request (`Request.metadata.conversation_id` empty) | Returned in `StreamInit.conversation_id` (`response.proto:41`); the client stores it verbatim (`app/src/ai/agent/conversation.rs:2422-2423`) and sends it back in `Request.metadata.conversation_id` (`app/src/ai/agent/api/impl.rs:125-129`). On later requests return the same value. Any string is accepted; use a UUID (session-sharing code parses it as one, `app/src/ai/agent/api.rs:128-136`). |
| request id | **server**, per request | `StreamInit.request_id` (`response.proto:47`). Stored as the exchange's `ServerOutputId` (`conversation.rs:2408-2411`). Also put it in every `Message.request_id` you create in this response (section 11). |
| run id | server; **leave empty** | `StreamInit.run_id`; a non-empty value is parsed as a cloud task id (`conversation.rs:2424-2425`). |
| root task id | **server**, in `CreateTask` on the first request | The client's own root task has a throwaway UUID until then (`app/src/ai/agent/task.rs:147-153`); `CreateTask` replaces it (`conversation.rs:3095-3124`). Later requests carry it as `task_context.tasks[i].id`. |
| message ids | **server**, for every message including echoes | `Message.id`, `task.proto:319-320`, "Globally-unique". Used to find the message for append/update (`task.rs:757-766`). |
| tool call id | **server** | `Message.ToolCall.tool_call_id` (`task.proto:607`). The client uses it as the action id (`app/src/ai/agent/api/convert_from.rs:652-659`) and returns it in `ToolCallResult.tool_call_id` (`convert_to.rs:777-781`). The provider's tool-call id can be used directly. |
| client-side conversation/exchange ids | client | never on the wire |

### How the client applies events

- `init`: `conversation.rs:2397-2427` and `:5036-5050` (`init_output`). Initialises the output of the pending exchange and stores the conversation id. Until this has run, adding messages fails (`task.rs:1025-1034`, `OutputNeverInitialized`).
- `client_actions`: applied in order by `app/src/ai/blocklist/history_model.rs:2053-2097`. **The first action that returns an error aborts the rest of that event's actions**; the error is only logged (`controller.rs:4094-4099`) and the stream continues.
- `finished`: `controller.rs:4491-4686`.

Actions (`response.proto:332-346`) the server needs:

- `create_task { task { id } }` (`response.proto:349`). No `dependencies.parent_task_id` means "this is the root" (`app/src/ai/agent/task/helper.rs:10-15`). `task.messages` may be pre-filled; they are applied to the current exchange (`task.rs:213-229`).
- `add_messages_to_task { task_id, messages[] }` (`response.proto:366-369`). The task must exist, else `TaskNotFound` (`conversation.rs:3306-3309`).
- `append_to_message_content { task_id, message, mask }` (`response.proto:380-386`). All three of `task_id`, `message`, `mask` must be set; the match arm requires `message: Some, mask: Some` (`conversation.rs:3484-3488`), otherwise it falls through to "Received unsupported client action" (`:3604-3606`). The message must already exist, else `MessageNotFound` (`task.rs:757-766`).
- `update_task_message { task_id, message, mask }`: replace masked fields, or insert if the id is new (`task.rs:657-748`). Optional.
- `update_task_description { task_id, description }`: sets the conversation title (`conversation.rs:1841-1852`: "task description > initial query"). Optional but cheap.
- `begin_transaction` / `commit_transaction` / `rollback_transaction`: optional; not needed.

### Streaming text

Deltas are **append actions with a field mask**, not repeated full messages.

1. First chunk: `add_messages_to_task` with a new `Message{ id: M, task_id, request_id, agent_output{ text: "first chunk" } }`.
2. Each later chunk: `append_to_message_content{ task_id, message{ id: M, agent_output{ text: "delta" } }, mask{ paths: ["agent_output.text"] } }`.

Mask semantics (`crates/field_mask/src/lib.rs:95-169`): paths are dot-separated **proto field names**; append requires both sides to be strings and concatenates (`:117-121`); a path naming an unknown field is silently ignored (`:106-114`). The constants the client itself uses: `mapping.rs:37-39`:

```rust
const AGENT_OUTPUT_TEXT_PATH: &str = "agent_output.text";
const AGENT_REASONING_TEXT_PATH: &str = "agent_reasoning.reasoning";
const TOOL_CALL_PATH: &str = "tool_call";
```

Reasoning ("thinking") text streams the same way into a `Message.agent_reasoning` (`task.proto:568-575`); the client sends `supports_reasoning_message = true` (`impl.rs:95`).

`AgentOutput.text` is rendered as markdown (`convert_from.rs:227-230`).

### (a) Plain streamed text reply, first request of a conversation

```
ResponseEvent.init            { conversation_id: C (new), request_id: R, run_id: "" }
ResponseEvent.client_actions  { actions: [
    create_task          { task { id: T } },                       # ONLY when request.task_context.tasks is empty
    add_messages_to_task { task_id: T, messages: [ Message{ id: M0, task_id: T, request_id: R, timestamp,
                                                           user_query{ query, context } } ] } ] }   # echo of the input
ResponseEvent.client_actions  { actions: [ add_messages_to_task { task_id: T, messages: [
                                   Message{ id: M1, task_id: T, request_id: R, agent_output{ text: "Hel" } } ] } ] }
ResponseEvent.client_actions  { actions: [ append_to_message_content { task_id: T,
                                   message{ id: M1, agent_output{ text: "lo" } }, mask{ paths: ["agent_output.text"] } } ] }
...
ResponseEvent.finished        { done{} }
<close body>
```

On a later request of the same conversation: no `create_task`; `C` and `T` are the values from the request (`metadata.conversation_id`, the root task's id).

Optional extras that cost nothing: `Message.model_used{ model_id, model_display_name }` (`task.proto:1475-1482`) in an `add_messages_to_task` makes the block show which model answered (`conversation.rs:3275-3296`); `update_task_description` sets the title.

### (b) One shell command, then a continuation

Response 1 (to the user's query):

```
init { conversation_id: C, request_id: R1 }
client_actions [ (create_task {T} if first), add_messages_to_task { T, [ user_query echo ] } ]
client_actions [ add_messages_to_task { T, [ Message{ id: M1, agent_output{ text: "I'll check." } } ] } ]   # optional text
client_actions [ add_messages_to_task { T, [ Message{ id: M2, task_id: T, request_id: R1,
                   tool_call{ tool_call_id: K, run_shell_command{ command: "ls", is_read_only: true, is_risky: false } } } ] } ]
finished { done{} }
```

The client queues tool calls only when the stream has completed and the exchange finished successfully (`controller.rs:4321-4327`, `:4384-4388`: `actions_to_queue.extend(output.get().actions())` then `action_model.queue_actions(...)`). It then asks the user or auto-runs (permissions are client-side), executes, and sends:

Request 2:

```
Request {
  task_context.tasks = [ Task{ id: T, messages: [ M0 user_query, M1 agent_output, M2 tool_call ] } ]
  input.user_inputs.inputs = [ UserInput{ tool_call_result{ tool_call_id: K, run_shell_command{ command, command_finished{ output, exit_code, command_id, .. } } } } ]
  input.context = InputContext (fresh)
  metadata.conversation_id = C
  settings = ...
}
```

Response 2:

```
init { conversation_id: C, request_id: R2 }
client_actions [ add_messages_to_task { T, [ Message{ id: M3, task_id: T, request_id: R2,
                   tool_call_result{ tool_call_id: K, context, run_shell_command{ ...copied from the request... } } } ] } ]   # echo
client_actions [ add_messages_to_task { T, [ Message{ id: M4, agent_output{ text: "..." } } ] } ]  + appends
finished { done{} }
```

Several tool calls in one response are allowed (`supports_parallel_tool_calls: true`, `impl.rs:82`); the client collects all results before answering (`app/src/ai/blocklist/action_model.rs:1434-1438`: "those actions will complete before we send any response to the server") and sends them as several `UserInput` entries. Rejected calls are missing from that request (section 4, dangling tool calls).

A tool call can be sent as one complete message once the provider has finished streaming its arguments; incremental tool-call updates (`update_task_message` with mask `tool_call`) are possible but not required.

## 4. How results and history come back, and conversion to chat messages

### The follow-up request

`app/src/ai/agent/api/impl.rs:66-151` builds every request:

- `task_context.tasks`: `conversation.compute_active_tasks()` (`controller.rs:3414`, `conversation.rs:1566-1584`), which is each task's server-authored `api::Task` (`task.source()`), filtered to tasks still "active" (root plus subagent tasks without a result, `app/src/ai/agent/linearization.rs:22-78`). On the first request it is **empty**, because the optimistic root has no source (`task.rs:543-545`, `:124-129`).
- `input`: the new inputs only (`convert_to.rs:58-289`). For a normal turn: `user_inputs{ inputs[] }`, each a `user_query` or `tool_call_result` (`request.proto:120-153`). `input.context` is the `InputContext` of the last input that has one (`convert_to.rs:64-68`).
- `metadata.conversation_id`: the stored server id or empty.

Where things sit:

| Item | In the request that delivers it | In later requests |
|---|---|---|
| new user text | `input.user_inputs.inputs[i].user_query.query` (`request.proto:75-76`, `:125`) | `tasks[].messages[].user_query.query`, **only if the server echoed it** |
| tool result | `input.user_inputs.inputs[i].tool_call_result` (`request.proto:184-229`) | `tasks[].messages[].tool_call_result` (`task.proto:1270-1323`), **only if echoed** |
| assistant text | n/a | `tasks[].messages[].agent_output.text` |
| assistant tool call | n/a | `tasks[].messages[].tool_call` |

Proof that the client does not add inputs to the task itself: the only writes to `source.messages` are `add_messages` (`task.rs:646`), `upsert_message` (`:746`), `append_to_message_content` (`:787`) and the splice for `MoveMessagesToNewTask`, all driven by server actions. `Message.UserQuery`, `ToolCallResult` etc. have "no client representation" as output (`convert_from.rs:595-607`), so echoing them does not render anything twice.

**Echo conversion.** The request-side and history-side wrappers are different messages with different field numbers, but the payload types are shared:

| | request side (`request.proto:190-228`) | history side (`task.proto:1281-1323`) |
|---|---|---|
| wrapper | `Request.Input.ToolCallResult` | `Message.ToolCallResult` (has extra `context = 11`) |
| `run_shell_command` | 2 | 2 |
| `read_files` | 3 | 5 |
| `apply_file_diffs` | 5 | 6 |
| `grep` | 8 | 9 |
| `file_glob_v2` | 15 | 19 |
| `read_shell_command_output` | 22 | 27 |
| `cancel` (Empty) | does not exist | 14 |

So decode with the generated types and re-wrap by variant; never copy bytes. Likewise `Request.Input.UserQuery` (`request.proto:75-92`) maps to `Message.UserQuery` (`task.proto:452-487`; copy `query`, `referenced_attachments`, `mode`, `intended_agent`, and set `context` from `Request.input.context`).

### Other input types the server will receive

`request.proto:55-73`. For plan 2 the server should handle `user_inputs` and `resume_conversation`, and answer the rest with a clean `finished{internal_error{"not supported"}}` (or treat the simple ones as a user query):

- `resume_conversation {}`: auto-resume after a broken stream (section 2). Continue from history.
- `query_with_canned_response{ query, type }` (`:235-252`): zero-state chips. Can be treated as a user query.
- `auto_code_diff_query{ query }`, `create_new_project{ query }`, `clone_repository{ url }`, `init_project_rules`, `create_environment`, `summarize_conversation{ prompt }`, `invoke_skill{ skill, user_query }`, `code_review`, `fetch_review_comments`, `start_from_ambient_run_prompt`: out of scope.
- `generate_passive_suggestions`: only on `/ai/passive-suggestions`; answer `init` + `finished{done}` (the client then finds no suggestion, `app/src/ai/blocklist/passive_suggestions/maa.rs:637-700`; errors there are silent).
- inside `user_inputs`: `cli_agent_user_query` (a query typed while a command is running; contains a `user_query` plus `running_command`, `request.proto:96-118`), `passive_suggestion_result`, and orchestration variants.

### Converting to OpenAI chat messages

Take the root task (the one whose `dependencies.parent_task_id` is empty; with only the core tools there are no subtasks) and walk `messages` in order (`task.proto:346-369`):

| `Message.message` | Chat message |
|---|---|
| `user_query{ query, context, referenced_attachments }` | `role: user`, content = query (plus any attachments/context you choose to render) |
| `agent_output{ text }` | `role: assistant`, content = text |
| `tool_call{ tool_call_id, <tool> }` | `role: assistant` with `tool_calls: [{ id: tool_call_id, function: { name, arguments } }]`. Merge consecutive `tool_call` messages, and a directly preceding `agent_output`, into one assistant message. |
| `tool_call_result{ tool_call_id, <result> }` | `role: tool`, `tool_call_id`, content = rendered result |
| `tool_call_result{ cancel }` | `role: tool`, content "cancelled by user" |
| `agent_reasoning` | drop (or pass back as reasoning if the provider wants it) |
| `model_used`, `request_metadata`, `server_event`, `update_todos`, `system_query`, others | skip (plan 2 never creates most of them) |

Then append the new inputs from `Request.input.user_inputs.inputs` in order (they are not in the history yet): `user_query` as `user`, `tool_call_result` as `tool`.

**Dangling tool calls.** A cancelled or rejected tool call yields no result: every `...Result::Cancelled` conversion returns `ConvertToAPITypeError::Ignore` (`crates/ai/src/agent/action_result/convert.rs:193-195`, `:330`, `:446`, `:523`, `:577`), and ignored inputs are dropped (`convert_to.rs:270-276`). The request-side `ToolCallResult` has no cancel variant at all. So history may contain `tool_call K` followed by a user query with no result for `K`. The server must insert a synthetic tool message ("cancelled") before calling the provider. (The client does the same thing itself only when forking a conversation, `history_model.rs:3624-3712`.) When tool calls finish, the client sends the follow-up request only if at least one result "should trigger a request upon completion" (`app/src/ai/blocklist/controller.rs:584-594`); if every call was cancelled the conversation is marked cancelled and nothing is sent (`app/src/ai/blocklist/action_model.rs:1488-1503`). When the user then types a new prompt, any finished results not yet sent are prepended to that request's inputs, before the `user_query` (`controller.rs:948-973`). So one request can carry `[tool_call_result..., user_query]`, with cancelled calls simply missing.

U2, observed 2026-12-19 (scripted provider, `UI_AGENT_REJECT=1 scripts/e2e-agent.sh`; the block's Reject key is `ctrl+c`): rejecting the only proposed command sends **no request** at rejection time. The UI marks the command with a "cancelled" icon and offers "ctrl alt R to resume conversation". The next prompt in the same conversation sends a request whose inputs are the user query alone; the rejected call has no result at all, while the task history still holds the call:

```
18:39:57.082373 agent_request conversation=568f185e-... model=auto inputs=user_query tasks=0 messages=0
18:39:57.082438 agent_finished request=e14b23d9-... reason=done text_chars=15 tool_calls=run_shell_command
   (command rejected with ctrl+c about 5 s later; nothing logged)
18:40:05.640822 agent_request conversation=568f185e-... model=auto inputs=user_query tasks=1 messages=2
```

`messages=2` is the server's own text message and tool-call message, so the history has `tool_call` with no result before the new query: the dangling call this section predicts. Only the one-command case was run; "finished results prepended to the next query" (several calls, some run, some rejected) was not exercised.

`Message.server_message_data` (`task.proto:335`) and `Task.server_data` (`task.proto:58`) are opaque strings the client round-trips. A stateless server can use them to keep per-message data (for example the provider's raw tool-call JSON or reasoning signature).

## 5. The core tools

Tool call oneof: `Message.ToolCall.tool` (`task.proto:610-648`). Results: request-side oneof `request.proto:190-228`, history-side `task.proto:1281-1323`. `ToolType` enum: `task.proto:2112-2150`.

**Where the client declares support:** `Request.settings.supported_tools` (`request.proto:420-424`, repeated `ToolType`; "the server will only emit tool calls that are in this list. If the list is empty / unspecified, the server can use any tool"). Built in `impl.rs:235-313`. Always present: `GREP, FILE_GLOB, FILE_GLOB_V2, READ_MCP_RESOURCE, CALL_MCP_TOOL, INIT_PROJECT, OPEN_CODE_REVIEW, RUN_SHELL_COMMAND, SUGGEST_NEW_CONVERSATION, SUBAGENT, WRITE_TO_LONG_RUNNING_SHELL_COMMAND, READ_SHELL_COMMAND_OUTPUT, READ_DOCUMENTS, CREATE_DOCUMENTS, EDIT_DOCUMENTS, SUGGEST_PROMPT, INSERT_REVIEW_COMMENTS`; for a local session (or a connected remote one) also `READ_FILES, APPLY_FILE_DIFFS` (and `SEARCH_CODEBASE` locally); more behind flags. **In an SSH session that is not "warpified" with a known host, `READ_FILES` and `APPLY_FILE_DIFFS` are absent** (`impl.rs:281-283`), so check the list on every request.

Related capability flags in `Request.settings` (`impl.rs:79-119`): `supports_parallel_tool_calls = true`, `supports_create_files = true`, `supports_create_file_overwrite = true`, `supports_long_running_commands = true`, `supports_v4a_file_diffs` (flag `V4AFileDiffs`, in the default cargo features, `app/Cargo.toml:609`), `supports_reasoning_message = true`, `supports_todos_ui = true`, `should_preserve_file_content_in_history = true`.

**Selected model:** `Request.settings.model_config.base` (`request.proto:548-550`), set from the active base model id (`impl.rs:72-73`). Also `cli_agent` and `computer_use_agent` (`:74-75`); `coding` is not set by this client; `base_model_context_window_limit` is the user's context-window override or 0 (`:76`). The id is whatever `LlmInfo.id` the server gave in the model list (section 7).

An unknown tool variant (`tool` unset) makes the whole `add_messages_to_task` fail with `MissingTool` (`convert_from.rs:646-648`).

### 5.1 Run a shell command

Call: `Message.ToolCall.RunShellCommand` (`task.proto:662-685`), oneof field `run_shell_command = 2`, `ToolType.RUN_SHELL_COMMAND = 0`.

| Field | Meaning for the client |
|---|---|
| `command = 1` | the command |
| `is_read_only = 2` | with permission "agent decides": read-only means auto-run (`app/src/ai/blocklist/permissions.rs:1026-1034`) |
| `uses_pager = 3` | if true (and waiting for completion) the client pipes through `cat` to avoid a pager (`app/src/ai/blocklist/action_model/execute/shell_command.rs:361-366`) |
| `citations = 4` | optional |
| `is_risky = 5` | see warning below |
| `wait_until_complete = 6` (oneof) | parsed (`crates/ai/src/agent/action/convert.rs:29-33`) but only used for the pager decision; it does **not** change how long the client waits |
| `risk_category = 7` | not read anywhere in this client (no reference outside the proto) |

**Auto-run warning.** `convert.rs:25-28` always produces `is_read_only: Some(..)`, `is_risky: Some(..)`. `permissions.rs:1000-1006`:

```rust
ActionPermission::AgentDecides | ActionPermission::Unknown => {
    if FeatureFlag::AgentDecidesCommandExecution.is_enabled() && is_risky == Some(false) {
        return CommandExecutionPermission::Allowed(CommandExecutionPermissionAllowedReason::AgentDecided);
    }
```

The flag is in the default cargo features (`app/Cargo.toml:560`). So under "agent decides", a server that leaves `is_risky` at its proto default (false) gets every command auto-executed. The default profile ships with `execute_commands: AlwaysAsk` (`crates/cloud_object_models/src/ai_execution_profile.rs:401`), but the user can change it. The server must set `is_risky`/`is_read_only` deliberately (have the model classify, default to risky). The user's denylist is always checked first (`permissions.rs:979-991`).

Result: `RunShellCommandResult` (`task.proto:1486-1516`), built in `crates/ai/src/agent/action_result/convert.rs:106-236`:

| Field | When |
|---|---|
| `command = 3` | the command actually run (the user may have edited it) |
| `command_finished = 5`: `ShellCommandFinished{ output=1, exit_code=2, command_id=3, start_ts=4, finish_ts=5 }` (`task.proto:1741-1747`) | finished within the wait |
| `long_running_command_snapshot = 4`: `LongRunningShellCommandSnapshot{ output=1, cursor=2, command_id=3, is_alt_screen_active=4, is_preempted=5, activity=6 }` (`attachment.proto:54-85`) | still running when the wait ended |
| `permission_denied = 6`: `PermissionDenied{ denylisted_command }` (`task.proto:1750-1752`) | command matched the denylist |
| `terminal_busy = 7`: `TerminalBusy{ running_command_id }` (`task.proto:1507-1509`) | another command is still running in that terminal |
| `output = 1`, `exit_code = 2` | deprecated, always default |
| no result at all | user cancelled before execution (`convert.rs:193-195`) |

**The 2-second rule.** `shell_command.rs:87`: `pub const MAX_WAIT_DURATION: Duration = Duration::from_secs(2);`. The run-command path calls `self.action_result_future(block_selector.clone(), None, ctx)` (`:385`) and with `delay == None` the timer is `Timer::after(Self::MAX_WAIT_DURATION)` (`:807`). When the timer fires before the block finishes, the result is a `LongRunningCommandSnapshot` with the output so far (`:845-894`). Any build, test run or install will hit this. Also, once one command goes long-running the client cancels the other pending command calls of that turn (`action_model.rs:1434-1451`).

To get the final output the server must then call **`ReadShellCommandOutput`** (`task.proto:1005-1016`; oneof field `read_shell_command_output = 23`; `ToolType.READ_SHELL_COMMAND_OUTPUT = 20`, always in `supported_tools`):

- `command_id = 1`: from the snapshot.
- `delay`: `duration = 2` (`google.protobuf.Duration`; only whole seconds are used, `crates/ai/src/agent/action/convert.rs:396-399`) or `on_completion = 3`. Both are capped at 120 s client-side (`shell_command.rs:91`, `:799-806`); an `on_completion` wait that hits the cap returns a snapshot with `is_preempted = true`.
- Result `ReadShellCommandOutputResult` (`task.proto:1885-1892`): `command = 1`, and one of `long_running_command_snapshot = 2`, `command_finished = 3`, `error = 4` (`ShellCommandError{ command_not_found }`, `task.proto:2098-2104`).

A reasonable server policy: on a snapshot result, either let the model decide (expose "wait for command" as a function) or loop `read_shell_command_output{ on_completion }` automatically until `command_finished`. Interactive input to a running command (`WriteToLongRunningShellCommand`, `task.proto:689-718`) can stay out of scope.

UNKNOWN: Warp's own server handles long-running commands by starting a "CLI subagent" subtask (`Subagent{ cli{ command_id } }`, `task.proto:934-950`; the client comment at `action_model.rs:1434-1436` says "the server can only spawn one CLI subagent"). The executor for `read_shell_command_output` looks the block up by id and has no dependency on a subtask (`shell_command.rs:478-552`), and the tool is declared for the main agent (`impl.rs:248`), so issuing it on the **root** task should work functionally. What is not settled by reading is how the block UI looks without the CLI-subagent subtask (the "agent is monitoring" indicator and the take-over controls). Experiment: answer a snapshot with a root-task `read_shell_command_output{ on_completion }` for `sleep 5; echo done` and check the block UI and the returned result.

U1, observed 2026-12-19 (patched build 0001-0008, Task 10 run `scripts/e2e-openai.sh wait`: OpenAI-compatible mock provider, `run_shell_command` `sleep 5; echo late` approved with Return, then the model's `wait_for_command` with the `command_id` from the snapshot, which the server sends as root-task `read_shell_command_output{ on_completion }`): **it works and the UI is clean.** The terminal sent the snapshot result about two seconds into the command, the server issued the wait, and about 3.2 s later the terminal sent `read_shell_command_output` with `command_finished` (exit code 0, output `late`); the follow-up reply then rendered normally. The wait needed no approval and got no block of its own. While waiting, the command block shows a running dot instead of the check mark, the agent text above the input reads "Waiting for it." (the model's text), the status line above the input says "Waiting for command to exit..." with three key chips (`Ctrl Shift I`, `Ctrl Shift J`, `Ctrl C`), and the input placeholder is "Steer the running agent" (screenshot `build/e2e-openai/wait/agent-3-approved-1.png`, git-ignored). Afterwards the block shows a check mark like any finished command. The snapshot's output carried the terminal's cursor marker: the model was given `Output so far:\n\n<|cursor|>` (`CURSOR_MARKER`, `app/src/terminal/model/block/interaction_mode.rs:564`, inserted on purpose where the cursor sits).

### 5.2 Read files

Call: `Message.ToolCall.ReadFiles` (`task.proto:730-737`), `read_files = 5`, `ToolType.READ_FILES = 2`.

- `files[]`: `File{ name = 1, line_ranges[] = 2 }`; `FileContentLineRange{ start, end }`, 1-indexed inclusive (`file_content.proto:12-16`); empty ranges means the whole file.

Result: `ReadFilesResult` (`task.proto:1521-1544`). Read from code (`crates/ai/src/agent/action_result/convert.rs:301-322`): this client always answers with the `any_files_success = 3` variant, never `text_files_success`:

- `AnyFilesSuccess{ files[]: AnyFileContent, failed_reads[]: FailedRead{ path, message } }`; `AnyFileContent` is `text_content: FileContent{ file_path, content, line_range }` or `binary_content: BinaryFileContent{ file_path, data }` (`file_content.proto:19-37`).
- `error = 2`: `Error{ message }` (no file could be read).
- cancelled: no result.

Range end. Observed 2026-12-19 (Task 10 run `scripts/e2e-openai.sh edit`; evidence: the mock's request log `build/e2e-openai/edit/mockllm.jsonl`, request 3, git-ignored): the range above is not inclusive at the client. The server sends the model's inclusive `end_line` as `end + 1`; for `start_line 2, end_line 3` of a file whose lines are `one`..`five` (wire range `{2, 4}`), the model received exactly `lines.txt (lines 2-3)`, `2|two`, `3|three`, without lines 1 and 4. So the client reads `start..end` with an exclusive end. The client's reader code was not re-read for this note; the conclusion rests on the observation.

### 5.3 Edit files

Call: `Message.ToolCall.ApplyFileDiffs` (`task.proto:749-820`), `apply_file_diffs = 6`, `ToolType.APPLY_FILE_DIFFS = 3`.

- `summary = 1`: shown as the title (`action/convert.rs:132`).
- `diffs[] = 2`: `FileDiff{ file_path, search, replace }`, a search/replace edit. Simplest form for an OpenAI-style "edit file" function.
- `new_files[] = 3`: `NewFile{ file_path, content, allow_overwrite }` (allowed because the client sends `supports_create_files`).
- `deleted_files[] = 4`: `DeleteFile{ file_path }`.
- `v4a_updates[] = 5`: `V4AFileUpdate{ file_path, move_to, hunks[]{ change_context[], pre_context, old, new, post_context, line_data } }`; only if `settings.supports_v4a_file_diffs`.

Empty strings are read as "absent" (`none_if_default`, `action/convert.rs:83-85`). The client shows the diff, the user may edit it, and applies it.

Result: `ApplyFileDiffsResult` (`task.proto:1559-1584`):

- `success = 1`: `updated_files_v2[]: UpdatedFileContent{ file: FileContent, was_edited_by_user }`, `deleted_files[]: DeletedFile{ file_path }` (`updated_files` deprecated, empty).
- `error = 2`: `Error{ message }` (the diff could not be applied; `action_result/convert.rs:437-445`).
- cancelled/rejected: no result.

Creating a file that already exists, observed 2026-12-19 (Task 10 run `scripts/e2e-openai.sh overwrite`; the server sends `new_files` with `allow_overwrite = false`): the first `edit_files` creating `exists.txt` (content `first`) was shown as a diff and accepted with Return. The second, creating the same path with `second`, was **not shown for approval**: the terminal failed it at once (the block reads "Create exists.txt again" with a cancelled icon) and returned `error{ message }`, which the model received as `Error: Could not create /tmp/warp-home/exists.txt because it already exists.` The file kept `first`.

UNKNOWN: the exact matching rules for `search` (whitespace tolerance, multiple matches, line-number prefixes). They live in `crates/ai/src/diff_validation` and `app/src/ai/blocklist/action_model/execute/request_file_edits*`; read those before writing the tool description in the prompt.

### 5.4 Grep

Call: `Message.ToolCall.Grep` (`task.proto:834-839`), `grep = 9`, `ToolType.GREP = 6`: `queries[] = 1`, `path = 2`.

Result: `GrepResult` (`task.proto:1606-1632`): `success{ matched_files[]: GrepFileMatch{ file_path, matched_lines[]: GrepLineMatch{ line_number } } }` or `error{ message }`; cancelled: no result.

The result has **no line text**. The model learns which files and line numbers matched and must read the files to see content. Tell the model this in the tool description.

`path` is resolved against the session's working directory (`app/src/ai/blocklist/action_model/execute/grep.rs:210-216`). Local sessions search with the ripgrep library, remote ones fall back to `grep` in the session (`grep.rs:337-400`). UNKNOWN: whether `queries` are treated as regexes or literals, and case sensitivity; read `run_ripgrep` in that file or try a query containing `.*`.

### 5.5 File-name search

Call: `Message.ToolCall.FileGlobV2` (`task.proto:850-862`), `file_glob_v2 = 15`, `ToolType.FILE_GLOB_V2 = 12`: `patterns[] = 1` ("Supports ?, *, []"), `search_dir = 2`, `max_matches = 3`, `max_depth = 4`, `min_depth = 5`. Read from code (`crates/ai/src/agent/action/convert.rs:201-211`): this client reads only `patterns` and `search_dir`; the three limits are dropped.

Result: `FileGlobV2Result` (`task.proto:1650-1670`): `success{ matched_files[]: FileGlobMatch{ file_path }, warnings }` or `error{ message }`; cancelled: no result.

A directory with unreadable subdirectories fails the whole search. Observed 2026-12-19 (Task 10 discovery run of `find_files` for `*.conf` in `/etc` inside the build container; evidence: screenshot `build/e2e10-disc1/find-etc/agent-3-done.png`, git-ignored, and the Task 10 report): `find` reported "Permission denied" for eight directories, the terminal returned `error{ message }` holding only find's stderr, so the model got the permission errors and no paths; the block shows a red cross. Read from code (`app/src/ai/blocklist/action_model/execute/file_glob.rs:302-318`): the client keeps the matches only when the `FileGlobV2Warnings` feature flag is on, which it is not in this build; inside a git repository it uses `git ls-files` instead and is not affected. The Task 10 check therefore searches `/etc/fonts`.

The older `FileGlob` (`file_glob = 10`, deprecated, `task.proto:842-847`; result `matched_files` as one string) is also supported. Use V2.

## 6. Context for the system prompt (field names)

`Request.input.context` is an `InputContext` (`input_context.proto:18-36`), filled in `convert_to.rs:787-928`. The same structure is stored per echoed message in `Message.UserQuery.context` / `Message.ToolCallResult.context`.

| What | Field | Proto |
|---|---|---|
| working directory, home | `directory.pwd`, `directory.home`, `directory.pwd_file_symbols_indexed` | `input_context.proto:41-45` |
| OS | `operating_system.platform`, `.distribution` | `:54-61` |
| shell | `shell.name`, `.version` | `:48-51` |
| time | `current_time` | `:22` |
| git | `git.head`, `git.branch`, `git.repository{name, owner, host}`, `git.pull_request{number, state, base_branch, url}` | `:97-147` |
| indexed codebases | `codebases[]{name, path}` | `:77-82` |
| project rule files (WARP.md, AGENTS.md etc.) | `project_rules[]{ root_path, active_rule_files[]: FileContent, additional_rule_file_paths[] }` | `:88-94` |
| selected text | `selected_text[]{text}` | `:38` |
| attached blocks (legacy position) | `executed_shell_commands[]` (deprecated): `ExecutedShellCommand{ command, output, exit_code, command_id, started_ts, finished_ts, is_auto_attached }` | `:32`, `attachment.proto:33-46` |
| attached images | `images[]{data, mime_type}` | `:64-74` |
| attached files | `files[]{content: FileContent}` | `:84-86` |
| skills, LSP servers | `updated_skills_context`, `updated_lsp_servers_context` | `:27-29`, `:149-155` |

Attachments referenced from the query text: `UserQuery.referenced_attachments` map (`request.proto:78`), values `Attachment` (`attachment.proto:18-29`): `plain_text`, `executed_shell_command`, `running_shell_command`, `drive_object`, `diff_set`, `document_content`, `file_path_reference`.

Query mode: `UserQuery.mode` (`UserQueryMode{ plan | orchestrate }`, `task.proto:2152-2159`); `UserQuery.intended_agent` (`AgentType`, `task.proto:2161-2165`).

Settings that describe user intent (`request.proto:398-543`): `rules_enabled` (2), `web_context_retrieval_enabled` (3), `planning_enabled` (6), `warp_drive_context_enabled` (7), `autonomy_level` (19: `SUPERVISED`/`UNSUPERVISED`, `request.proto:753-759`), `isolation_level` (20: `NONE`/`SANDBOX`), `web_search_enabled` (21), `supported_tools` (9), `model_config` (1). MCP: `Request.mcp_context` (`request.proto:701-750`).

Not in the request:

- The user's **command/file permission settings** (always ask, allowlist, denylist). They are enforced in the client (`app/src/ai/blocklist/permissions.rs`). The server only influences them through `is_read_only`/`is_risky`.
- **Global rules** stored in Warp Drive. `InputContext` has only `project_rules`; Warp's server reads Drive rules itself when `rules_enabled` is set. Out of scope until the Drive plan.
- Secrets may be redacted from inputs before sending when the user enabled secret redaction (`impl.rs:56-58`).

---

## 7. Model picker

Full detail, including the reconstructed query text and a complete example response, is in section A of `docs/research/graphql-notes.md`. Summary:

**The login-free client never asks for the model list.** The picker reads an in-memory catalogue and does not fetch when opened. The catalogue is filled from three places, none of which runs in this build:

1. the `GetUser` response (`app/src/auth/auth_manager.rs:471-473`): never sent, `refresh_user` returns early for the placeholder credentials (`auth_manager.rs:308-311`);
2. the workspace-metadata query `GetWorkspacesMetadataForUser` (`app/src/server/server_api/team.rs:152-157`): its poller never starts;
3. `LLMPreferences::refresh_available_models`, which sends `GetFeatureModelChoices` (`app/src/ai/llms.rs:2003-2019`). Its callers are onboarding (never shown, the placeholder user is logged in and onboarded), a ChatGPT-connection *change* (`llms.rs:2063-2085`), and

```rust
#[cfg(feature = "agent_mode_evals")] me.refresh_available_models(&ResolvedTeamScope::teamless(), ctx);   // llms.rs:898-903
```

which is not compiled in.

Without a list the client uses hard-coded defaults (`llms.rs:708-805`): one entry shown as "auto (cost-efficient)" and requests carrying `model_config.base = "auto"`, `cli_agent = "cli-agent-auto"`, `computer_use_agent = "computer-use-agent-auto"`. AI is not disabled by a missing list.

**Ways to get a server-defined list into the client:**

- (a) Client patch: extend the `cfg` at `llms.rs:902` to the login-free build. `GetFeatureModelChoices` then fires once per start. Smallest change; recommended.
- (b) No client patch: the server sets `StreamFinished.should_refresh_model_config = true`, which calls `TeamUpdateManager::refresh_workspace_metadata` (`app/src/ai/blocklist/controller.rs:4681-4685`; guard is only `is_logged_in()`, `app/src/workspaces/update_manager.rs:163-181`). That sends `GetWorkspacesMetadataForUser`, a much larger query (`crates/graphql/src/api/queries/get_workspaces_metadata_for_user.rs`, 298 lines; it also carries workspaces, teams, pricing and experiments) and only happens after the first agent reply. Its response shape and side effects (it would create a workspace in the client) were not worked out. UNKNOWN; not recommended for plan 2.
- (c) No list at all: the server maps `auto` to its configured default model. Works today with zero client change, but no picker.

Independent of the server, users can already add their own OpenAI-compatible endpoints in the client settings; those ids arrive in `model_config.base` together with `Request.settings.custom_model_providers` / `api_keys` (`impl.rs:99-100`, `:120`), so the server can see ids it never advertised.

**`GetFeatureModelChoices`** (structs: `crates/graphql/src/api/queries/get_feature_model_choices.rs:5-139`; never yet seen on the wire, query text reconstructed):

```
user(requestContext) { __typename ... on UserOutput { user { workspaces { featureModelChoice {
  agentMode | planning | coding | cliAgent | computerUseAgent {
    defaultId
    choices { displayName baseModelName id reasoningLevel usageMetadata{creditMultiplier requestMultiplier}
              description disableReason visionSupported spec{cost quality speed} provider
              hostConfigs{enabled modelRoutingHost} pricing{discountPercentage}
              contextWindow{isConfigurable min max default} }
    preferredCodexModelId } } } } } }
```

Minimal valid response:

```json
{"data":{"user":{"__typename":"UserOutput","user":{"workspaces":[{"featureModelChoice":{
  "agentMode":       {"defaultId":"m1","choices":[MODEL],"preferredCodexModelId":null},
  "planning":        {"defaultId":"m1","choices":[MODEL],"preferredCodexModelId":null},
  "coding":          {"defaultId":"m1","choices":[MODEL],"preferredCodexModelId":null},
  "cliAgent":        {"defaultId":"m1","choices":[MODEL],"preferredCodexModelId":null},
  "computerUseAgent":{"defaultId":"m1","choices":[MODEL],"preferredCodexModelId":null}}}]}}}}
```

`MODEL`:

```json
{"displayName":"My model","baseModelName":"My model","id":"m1","reasoningLevel":null,
 "usageMetadata":{"creditMultiplier":null,"requestMultiplier":1},
 "description":null,"disableReason":null,"visionSupported":false,"spec":null,"provider":"UNKNOWN",
 "hostConfigs":[],"pricing":{"discountPercentage":null},
 "contextWindow":{"isConfigurable":false,"min":0,"max":0,"default":0}}
```

Rules (`app/src/server/server_api/ai.rs:2849-2868`, `:4167-4260`; `llms.rs:584-613`):

- `__typename` must be `"UserOutput"`; only `workspaces[0]` is used; an empty `workspaces` fails the fetch.
- `choices` must be non-empty for `agentMode`, `coding`, `cliAgent` and `computerUseAgent`, or the whole fetch fails. `planning` must be well-formed but is discarded.
- `defaultId` not in `choices` is tolerated (first choice becomes default).
- `disableReason` must be `null`; any value makes the row unselectable (`app/src/terminal/input/models/data_source.rs:152-155`).
- `provider`: `ANTHROPIC|GOOGLE|OPENAI|UNKNOWN|XAI`; only affects the icon. `UNKNOWN` is safe.
- `contextWindow` numbers are unsigned 32-bit JSON numbers. Zeros are fine.
- An `id` or `displayName` containing "auto" is treated as an auto model (icon, sorted first).
- Send every selected field, with explicit `null` for nullable ones (section 9).

The list lives in memory only when there is no workspace (`app/src/workspaces/user_workspaces/team_workspace_settings.rs:814-831`), so it must be fetched on every start. The user's choice is stored client-side (per-pane override, or the execution profile's `base_model`; `llms.rs:909-963`) and reaches the server only as `Request.settings.model_config.base` (section 5).

On fetch failure: logged, defaults stay; no retry, no UI error (`llms.rs:2014-2019`).

## 8. Gating

Detail: section B of the GraphQL notes file.

**`AISettings::is_any_ai_enabled`** (`app/src/settings/ai.rs:2277-2288`):

```rust
*self.is_any_ai_enabled
    && warp_core::channel::ChannelState::is_server_configured()
    && !is_anonymous_or_logged_out
    && !self.is_ai_disabled_due_to_remote_session_org_policy(app)
```

In the login-free build with a server URL set, all four terms pass: the setting defaults to true, the placeholder user counts as logged in and not anonymous (`crates/warp_server_auth/src/auth_state.rs:370-372`), and with no workspace the remote-session policy allows AI. None of them depends on a server response.

**Request limits.** Before any server answer the client assumes 150 requests with 0 used (`app/src/ai/request_usage_model.rs:120-141`), so nothing is gated today. Things to know:

- `GetRequestLimitInfo` is sent once at start while no cached value exists (`app/src/ai_assistant/requests.rs:132-140`) and **after every agent response** (`controller.rs:4432-4434`). On error the old value stays (`request_usage_model.rs:349-352`).
- When a prompt is submitted while the client believes no requests remain, submission is blocked client-side (`app/src/terminal/input.rs:15033-15055`, `app/src/ai/blocklist/prompt/prompt_alert.rs:255-307`, `:535-549`).
- **Trap:** remaining requests with `isUnlimited: true` is computed as `limit` itself (`request_usage_model.rs:525-534`), so `{"isUnlimited": true, "requestLimit": 0}` means "none left" and blocks AI. Always send `isUnlimited: true` **and** a large `requestLimit`.
- The 150 default is only a default: if the server keeps answering 404, the count never increases client-side (it is server-reported), so AI keeps working. Answering properly is still better because a wrong 200 answer is worse than a 404.

"Not limited" response (all fields required; the two `...Cents` ones may be null):

```json
{"data":{"user":{"__typename":"UserOutput","user":{
  "workspaces":[],
  "requestLimitInfo":{"isUnlimited":true,"nextRefreshTime":"2099-01-01T00:00:00Z","requestLimit":1000000,
    "requestsUsedSinceLastRefresh":0,"includedUsageCents":null,"usageCentsUsedSinceLastRefresh":null,
    "requestLimitRefreshDuration":"MONTHLY","isUnlimitedVoice":true,"voiceRequestLimit":1000000,
    "voiceRequestsUsedSinceLastRefresh":0,"isUnlimitedCodebaseIndices":true,"maxCodebaseIndices":1000,
    "maxFilesPerRepo":100000,"embeddingGenerationBatchSize":100},
  "bonusGrants":[]}}}}
```

`requestLimitRefreshDuration` must be one of `EVERY_TWO_WEEKS|MONTHLY|WEEKLY` (no fallback variant; anything else fails the whole response). The query-text comment in `crates/graphql/src/api/queries/get_request_limit_info.rs:9-66` is stale; the structs are authoritative (`crates/graphql/src/api/ai.rs:51-67`).

`GetAICreditAvailability` (not seen at idle; sent on workspace/API-key change events, `app/src/lib.rs:1960-1981`): if answered with `{"available": true, "denialReason": "NONE", "creditSource": "BASE_LIMIT"}` it overrides every quota check (`request_usage_model.rs:551-565`). 404 is fine.

**Feature flags** are compile-time (`app/src/features.rs:23-573`, cargo `default` features in `app/Cargo.toml:511-726`, minus `LOCAL_BUILD_DISABLED_FLAGS`, `crates/warp_features/src/lib.rs:1146-1214`). No server response turns agent features on or off in this build (experiments are only applied after a `GetUser`, which is never sent). On: `agent_mode`, `agent_decides_command_execution`, `v4a_file_diffs`, `inline_model_selector`, among others. Off: `predict_am_queries`, `prompt_suggestions_via_maa`.

**Onboarding / anonymous gates:** none apply (placeholder user is logged in, onboarded, not anonymous).

**Startup GraphQL operations.** None of the six blocks or degrades AI when it fails; each logs and keeps defaults, without retry timers or toasts. Neutral answers (query texts in the GraphQL notes file, section B.4):

| Operation | Count at start | On 404 | Neutral 200 response |
|---|---|---|---|
| `GetConversationUsage` | 2 | logged | `{"data":{"user":{"__typename":"UserOutput","user":{"conversationUsage":[]}}}}` |
| `GetRequestLimitInfo` | 1 (until cached) + after each agent reply | WARN, default 150/0 kept | see above |
| `GetAvailableHarnesses` | 1 | ERROR log, default kept | `{"data":{"user":{"__typename":"UserOutput","user":{"availableHarnesses":{"harnesses":[{"harness":"OZ","displayName":"Warp","enabled":true,"availableModels":[]}]}}}}}` |
| `GetChatGPTConnection` | 2 | WARN | `{"data":{"user":{"__typename":"UserOutput","user":{"chatgptConnection":null}}}}` |
| `UserGithubInfo` | 2 | debug log | `{"data":{"userGithubInfo":{"__typename":"GithubConnectedOutput","username":null,"installedRepos":[],"appInstallLink":""}}}` (root field is `userGithubInfo`, not `user`) |
| `GetReferralInfo` | 1 | INFO | `{"data":{"user":{"__typename":"UserOutput","user":{"referrals":{"referralCode":"","numberClaimed":0,"isReferred":false}}}}}` |

Two hazards in "neutral" answers: a negative `numberClaimed` **panics the client** (`app/src/server/server_api/referral.rs:56-57`, `.expect("Negative referral count")`), and an empty `harnesses` list disables cloud-agent start checks (harmless here, but mirror the default).

Safe policy for any operation the server does not know: HTTP 404 (what the client has been tested against all along) rather than a guessed 200 body.

UNKNOWN: which further GraphQL operations fire during agent use (for example conversation title generation, conversation persistence, codebase-index sync). The audit only covered idle start plus typing one command. Experiment: run one agent conversation against the logging stub and diff the operation names; anything new that is answered 404 and logs only is fine.

U4, observed 2026-12-19 in the Task 4 runs (companion server, scripted provider): **no operation was logged as `unhandled` during or after a conversation.** What each run showed, as far as the Task 4 report records it:

- *The 30-second run* (one prompt, one approved command, follow-up reply, then 30 s more observation through an experiment-only UI wrapper): nothing logged as `unhandled` during the conversation or in the 30 s after it. The report does not give this run's timestamps, nor whether it is the same run as the trailing-slash run below.
- *A run the report does not identify* is the source of this sample: the only `unhandled` lines were the start-up pollers and their retries, all before the first prompt (18:40:42-18:40:57, prompt at 18:41:05). It is neither the rejection run (prompts at 18:39:57 and 18:40:05) nor the final gate run (prompt at 18:46:45).

  ```
  WARN ... unhandled method=POST path=/graphql/v2 operation=GetUpdatedCloudObjects
  WARN ... unhandled method=POST path=/graphql/v2 operation=GetWorkspacesMetadataForUser
  ```

  (four each: first try plus three retries, then "Retries exhausted" in the terminal's log).
- *The trailing-slash run of section 1 (U7)*, with the server under strace: the only Task 4 run whose raw request lines were recorded; its agent requests carry the doubled slash because of the slash in the server address. The sequence the server read, in order:

  ```
  GetRequestLimitInfo, GetAvailableHarnesses, GetReferralInfo, UserGithubInfo,
  GetConversationUsage x2, GetRequestLimitInfo, UserGithubInfo,            (start-up, all answered)
  GetUpdatedCloudObjects x4, GetWorkspacesMetadataForUser x4,              (start-up pollers, 404)
  //ai/multi-agent, GetRequestLimitInfo, //ai/multi-agent, GetRequestLimitInfo
  ```

- *The rejection run (U2)*: the report records its agent lines only (section 4), not its `unhandled` lines.
- *The final gate run* (prompt at 18:46:45): the `unhandled` lines were the start-up pollers only, four of each, 18:46:21-18:46:36.

So during agent use the terminal adds only `GetRequestLimitInfo` after each response, which the server answers; no title generation, persistence or passive-suggestion request was sent. This matches the addendum's point 5. Not exercised: thumbs up/down, the conversation list, long sessions.

Confirmed 2026-12-19 in the Task 10 runs (patched build 0001-0008, OpenAI-compatible provider path with `tools/mockllm`, `scripts/e2e-openai.sh`, scenarios core, read, find, grep, edit, overwrite, wait, picker, down): in every run's `server.log` the `unhandled` lines are only `GetUpdatedCloudObjects` and `GetWorkspacesMetadataForUser`, all before the first `agent_request`; opening the model picker and choosing a model added none.

## 9. GraphQL transport

- `POST {server_root}/graphql/v2?op=<OperationName>` (`crates/graphql/src/client.rs:120-129`), JSON body `{"query": "...", "variables": {...}, "operationName": "..."}` (cynic `Operation`), `Authorization: Bearer <token>`. One operation per request; the full query text every time.
- No introspection, persisted queries, batching or GET anywhere in the client. The server can dispatch on `op` / `operationName` and return canned JSON without a GraphQL engine.
- The only websocket subscription is the Drive update stream; nothing AI-related.
- Every operation's variables include `requestContext` (`{"clientContext":{"version":null},"osContext":{...}}`).
- Response handling (`client.rs:154-216`, `crates/warp_server_client/src/graphql_helpers.rs:106-196`):

| Server answer | Client |
|---|---|
| non-200 | `HttpError{status, body}`; body not parsed; caller logs |
| 200 but body does not match the expected struct | "Failed to deserialize GraphQL response"; whole response lost |
| 200 `{"data":null,"errors":[...]}` | error "missing response data for <Op>: ..." after an ERROR log |
| 200 with `data` and `errors` | `data` is used; errors only logged |
| 401 with header `X-Warp-Anonymous-Session-Rejected: true` | raises a re-auth event; never send |
| any `errors[].message` containing `User not in context: Not found` | treated as "account disabled"; never send |

- Union results are selected with inline fragments, so result objects need `"__typename"` (for example `"UserOutput"`). An unknown typename maps to the fallback variant, which callers treat as failure.
- Scalars: `Time` is an RFC 3339 string; `Uint` is a plain non-negative JSON number; enums are `SCREAMING_SNAKE_CASE`; some enums have no fallback and reject unknown values.
- UNKNOWN (cynic source not on disk): whether a *missing* key for a nullable field is an error. From memory of cynic 3.x it is, so always send explicit `null`. Experiment: answer `GetChatGPTConnection` with `{"data":{"user":{"__typename":"UserOutput","user":{}}}}` and look for `Failed to refresh ChatGPT connection` in the client log.
- Query texts in the GraphQL notes file are reconstructed from the structs; their lengths match the body sizes recorded by the logging stub for six operations, which confirms field sets but not byte-exact formatting.

## 10. The two helper endpoints

Both: `POST`, JSON body, `Authorization: Bearer`, JSON response expected; non-2xx becomes an error via `error_for_status_with_body` (`app/src/server/server_api.rs:1167-1196`, `:1227-1262`). Field names are snake_case as written (no serde rename).

### `/ai/generate_input_suggestions` (next-command suggestion)

Request (`app/src/ai/predict/generate_ai_input_suggestions/api/request.rs:14-46`):

```
{ "context_messages": [string], "history_context": string, "system_context"?: string,
  "rejected_suggestions": [string], "prefix": string|null, "block_context"?: {...}, "previous_result"?: {...} }
```

Response (`.../api/response.rs:10-22`), all three fields required:

```
{ "commands": [string], "ai_queries": [ { "query": string, "context_block_ids": [string] } ], "most_likely_action": string }
```

Sent only when local history and completions give nothing (`app/src/ai/predict/next_command_model.rs:470-553`). On error: `log::error!("Failed to generate Next Command suggestion: ...")` and nothing else (`:610-612`).

Cheapest answers:

- HTTP 404 (current behaviour): one ERROR log line per attempt, no user-visible effect.
- `200 {"commands":[],"ai_queries":[],"most_likely_action":""}`: parses. With a typed prefix, `"".starts_with(prefix)` is false, so the client logs a warning and returns (`:586-597`). With no prefix it stores an empty predicted command and emits "suggestion ready". UNKNOWN whether an empty ready suggestion shows anything (an empty ghost text should be invisible, but the consumer was not read). Experiment: return this body and watch the input after a command finishes.

### `/ai/generate_am_query_suggestions` (suggested agent prompt after a command)

Request (`app/src/ai/predict/generate_am_query_suggestions/api/request.rs:11-25`):

```
{ "context_messages": [string], "system_context"?: string, "exit_code": int }
```

Response (`.../api/response.rs:10-52`):

```
{ "id": string, "suggestion": null | {"simple": {"query": string, "should_plan_task": bool}}
                                   | {"coding": {"query": string, "files": [{"file_name": string, "line_numbers": [int]|null}]}} }
```

Cheapest answer: `200 {"id":"","suggestion":null}`, which maps to "no suggestion" (`app/src/ai/blocklist/passive_suggestions/legacy.rs:719-725`). A 404 instead yields `report_error!("Failed to fetch prompt suggestions")` and an `Error` suggestion state (`legacy.rs:314-321`), so the 200 is preferable here.

### Related

`POST /ai/passive-suggestions` (same protobuf/SSE format as the agent): answer `init` + `finished{done}`. Other `/ai/*` REST endpoints exist (`/ai/relevant_files`, `/ai/generate_code_review_content`, others in `app/src/server/server_api.rs` and `server_api/ai.rs`) and were not seen in the audit; 404 is the safe default.

## 11. Failure modes worth knowing before writing the server

Ordered by how likely they are to cost a day.

1. **History has no inputs unless echoed** (section 4). Symptom: the model forgets the user's question and every tool result on the next turn.
2. **Second `CreateTask`.** `conversation.rs:3095-3124` removes the root task from the store, then `into_server_created_task` fails with `UnexpectedUpgrade` for a task that is already server-backed (`task.rs:166-231`), leaving the conversation without its root. Send `create_task` only when `task_context.tasks` is empty. Conversely, on the first request you must send it, or `add_messages_to_task` fails with `TaskNotFound` (the client's optimistic root has a different id).
3. **Missing `Message.request_id`.** Live rendering works without it, but restoring a saved conversation groups messages into exchanges by `request_id` (`app/src/ai/agent/conversation/convert_conversation.rs:332-381`). Set `id`, `task_id`, `request_id`, `timestamp` on every message.
4. **One bad action drops the rest of its batch silently** (`controller.rs:4094-4099`). Keep `client_actions` events small (one logical step each) so a mistake is visible and contained.
5. **`append_to_message_content` / `update_task_message` without `mask` or `message`** are ignored as "unsupported client action" (`conversation.rs:3604-3606`). A wrong mask path is silently a no-op (`crates/field_mask/src/lib.rs:106-114`). Symptom: only the first chunk of text appears.
6. **Shell commands and the 2-second snapshot**, and **`is_risky` defaulting to "safe"** (section 5.1).
7. **HTTP errors are retried.** Up to 3 automatic re-sends for 5xx/408/429/transport/parse errors; a 4xx other than 408/429 fails at once. After partial output the client sends `resume_conversation` instead (section 2). The server must be idempotent for a re-sent request and must handle `resume_conversation`.
8. **Stream must end with `finished`.** Closing without it looks like a network failure and triggers recovery.
9. **Exactly 200 and `text/event-stream`**; URL-safe padded base64; one event per `data:` line.
10. **`StreamInit.run_id`** non-empty is parsed as a task id; leave empty. **`should_refresh_model_config`** true triggers a large workspace query; leave false.
11. **`supported_tools` varies per request** (no `READ_FILES`/`APPLY_FILE_DIFFS` in a plain SSH session). Offer the model only tools that are listed.
12. **Dangling tool calls** after cancel/reject (section 4), and results that arrive together with a new user query in one request.
13. **Tool result field numbers differ** between request and history wrappers (section 4). Re-wrap by type.
14. **Other input types** arrive from UI buttons (`query_with_canned_response`, `init_project_rules`, `summarize_conversation`, `invoke_skill`, ...). Answer unsupported ones with `init` + `finished{internal_error{message}}` on a 200 stream; never with an HTTP error (retries) and never with a bare `finished{done}` and no message (the block would stay empty).
15. **Subtasks.** With only the core tools the server never creates subtasks, so `task_context.tasks` has one task. If it ever contains more, use the one without `dependencies.parent_task_id`.
16. **GraphQL answers that are worse than 404**: `isUnlimited: true` with `requestLimit: 0` blocks AI; negative `numberClaimed` panics; a non-null `disableReason` greys out a model; the string `User not in context: Not found` in an error disables the account state.
17. **No protocol version handshake** exists on the agent endpoint; the client's proto revision is fixed by `Cargo.toml:358` (`c70916a`). Generate server types from that exact revision. The protos use `edition = "2023"`, so the server's protobuf toolchain must support editions.
18. **Secrets redaction**: with the user's redaction setting on, command text and outputs in requests may contain redacted placeholders (`impl.rs:56-58`).

## UNKNOWN list (all need the running client)

| # | Question | Experiment |
|---|---|---|
| U1 | Does root-task `read_shell_command_output{on_completion}` give a clean UI for a long command without a CLI subagent task? | **Settled 2026-12-19 (section 5.1):** yes; the block shows a running dot and "Waiting for command to exit...", no approval, no extra block, the result holds the final output |
| U2 | Exact request after rejecting a tool call (expected: none until the next prompt, then results + query together) | **Settled 2026-12-19 (section 4):** no request on reject; next prompt sends `user_query` only, the rejected call has no result |
| U3 | Is a missing JSON key for a nullable GraphQL field an error? | section 9 |
| U4 | Which extra GraphQL/REST calls occur during an agent conversation | **Settled 2026-12-19 (section 8):** only `GetRequestLimitInfo` after each response; nothing unhandled |
| U5 | `search` matching rules of `apply_file_diffs`; regex or literal for `grep.queries` | read `crates/ai/src/diff_validation` and `grep.rs::run_ripgrep`, or try |
| U6 | Does an empty `most_likely_action` show anything | section 10 |
| U7 | Is a trailing slash in the server URL trimmed | **Settled 2026-12-19 (section 1):** not trimmed; requests arrive as `//ai/multi-agent`, `//graphql/v2` |
| U8 | Byte-exact GraphQL query formatting (only matters if the server parses queries) | compare with stub captures if bodies are recorded |
| U9 | `GetWorkspacesMetadataForUser` response shape, if route (b) of section 7 is ever wanted | reconstruct from the 298-line struct file |

---

## Addendum: late findings from the GraphQL pass (read before relying on sections 7, 8, 10)

The delegated pass finished after the sections above were written and added sections B5 (other GraphQL operations during AI use) and D (helper endpoints in depth) to `docs/research/graphql-notes.md`. I confirmed the first point below myself; the rest are that pass's findings from reading source, not re-checked by me.

1. **`upstream/` has uncommitted edits (16 modified files, 2 new) on top of `8b1fe03`.** Confirmed with `git status`. They are not mine. Sections 1-6 above cite files outside that set except `crates/warp_server_auth/src/credentials.rs` and `crates/warp_features/src/lib.rs`, whose line numbers may have shifted. What the edits change:
   - A new `AuthManager::start_local_session` (`app/src/auth/auth_manager.rs:329-348`) runs at start when a server is configured. It starts the workspace and Drive pollers and a request-limit refresh. So the working tree sends `GetWorkspacesMetadataForUser` and `GetUpdatedCloudObjects` at start and about every 10 minutes, and `GetRequestLimitInfo` at every start. Section 8's "pollers never start" describes the committed state only.
   - It still does not fetch the model list. Section 7's conclusion stands, with a simpler patch point: one line in `start_local_session` calling `LLMPreferences::refresh_available_models`.
   - `ChatGPTSubscription`, `SoloUserByok`, `SuperGrok`, `GeminiEnterprise` are now forced off, so `GetChatGPTConnection` is no longer sent and user-supplied API keys are off (custom endpoints still default on).
   - Server experiments are ignored in the login-free build.
2. **Profile edits, including "set default model", are dropped until `GetUpdatedCloudObjects` has succeeded once** (GraphQL notes B5.6; the sync queue stays closed). If the working-tree pollers ship, the server must answer that operation with 200 or the model choice will not stick. Code-derived, untested.
3. **AI is blocked as "offline" unless NetworkManager reports full internet connectivity** (state 70; `crates/warpui/src/windowing/winit/linux/zbus/network_status.rs:40-50`). The client never probes the companion server. A machine on a LAN without internet, with the server on localhost, shows "no connection" and refuses prompts. Without NetworkManager the app stays online. Each offline-to-online change also starts the pollers, even in the committed state.
4. **A UUID in `StreamInit.run_id` makes the client send an `UpdateAgentTask` mutation on every status change** and may open an agent-events stream. Keep `run_id` empty (already advised in section 3).
5. **No GraphQL is sent when entering the agent view, opening the model picker, or opening the conversation list.** After a prompt: `GetRequestLimitInfo` only. Thumbs-down sends `ProvideNegativeFeedbackResponseForAiConversation` (404 is fine).
6. **Both helper endpoints reject `{}`**; the neutral bodies in section 10 are confirmed as the minimum.

Extra UNKNOWNs from that pass: side effects of returning a non-empty `workspaces` list; whether an all-null `GetUpdatedCloudObjects` answer deletes local-only Drive objects; encodings of some `generate_input_suggestions` request fields.
