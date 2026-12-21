# Warp without Warp's servers: design

> Note (2026-12-21): the product is now called ZischT (terminal `zischt`, server `zischt-server`; plan `docs/superpowers/plans/2026-12-21-zischt-rename.md`). This spec is kept as written under the old name `warp-local`; for current names and paths see `docs/server.md`, `README.md` and `NOTICE`.

Date: 2026-12-13
Status: draft, awaiting approval

## Intent

A patched build of the open-source Warp terminal for Arch Linux that talks
only to servers its owner names. Today Warp requires an online account and
runs its agent on Warp's closed server. The owner wants control over which
servers the terminal contacts, and wants the agent features to run on models
they already pay for or host.

One person uses it, possibly from several machines.

## Goals

1. The terminal starts and works with no Warp account and no login screen.
2. The terminal makes no network calls to Warp, Firebase, telemetry, crash
   reporting or update services. The only server it contacts for product
   features is the companion server at an address the user configures.
   (Calls the user causes themselves, such as MCP servers they add or links
   they open, are not in scope of this rule.)
3. Warp's agent works against the user's models:
   - Melious (OpenAI-compatible, `https://api.melious.ai/v1`; currently
     GLM 5.3 and DeepSeek 4.1 on the user's plan),
   - any local OpenAI-compatible provider,
   - Claude Code under the user's subscription, driven through the real
     `claude` client.
4. Most agent tools work, plus the model picker, input suggestions, block
   titles and our own prompts. "Our own prompts" means the system prompts
   the companion server gives the models, since Warp's are not public.
5. Warp Drive works in full for one person, stored on the companion
   server: notebooks, workflows, prompts, environment variables, folders,
   trash, agent rules, agent profiles, MCP server definitions and synced
   settings, with live updates between the owner's terminals. The owner
   chose this over a local-only workaround so that nothing is half
   supported in the terminal.
6. Both parts install as Arch packages built from source.

**Acceptance test for goal 2** (my call): with network capture running,
start the terminal, leave it idle, and run one agent conversation. The only
connections it opens by itself go to the configured companion server. Step 1
includes an audit of everything the app fetches unprompted, including
third-party fetches such as galleries, skills or assets from GitHub or a
CDN; each one is removed or made an explicit setting that is off by
default. The audit result is written down with the patches.

## Non-goals

Disabled and hidden, not reimplemented: session sharing, teams, cloud
agents (Oz), billing and credits, referrals, hosted login, autoupdate.

Within Drive, everything that involves other people is out (my reading of
"teams are not of interest"; the owner has not confirmed this line):
sharing objects with guests, link sharing, ownership transfer, team
drives. Those controls are hidden and the server answers "not available".
Cloud-agent objects that happen to live in Drive (cloud environments,
scheduled agents, cloud agent configs) are also out.

Also out: macOS and Windows builds, multi-user access control, publishing
to the AUR (the package is for the owner's machines; publishing is a later,
separate decision that needs a new name and icon because AGPL grants no
trademark rights).

## Anti-goals

- A fork so invasive it cannot follow upstream. The client patch must stay
  small and mechanical.
- Any silent fallback to Warp's servers. If the companion server is
  unreachable, features fail visibly.
- Using the Claude subscription login outside the Claude Code client.

## Constraints and facts found

Verified by reading upstream `main` at commit `4fe8cfc` (2026-12-13) and
`warpdotdev/warp-proto-apis`. Nothing has been built or run yet.

- License: AGPL v3 for the app, MIT for the UI crates. Forking is allowed.
- The AUR `warp-terminal` package builds the `warp-oss` binary from source
  with `--features 'release_bundle,gui,nld_classifier_v2'`. It pins the tag
  `v0.2026.05.27.09.22.stable_00`. Upstream's public tags stop in June 2026
  while `main` keeps moving.
- Server addresses are hard-coded for the OSS build in `app/src/bin/oss.rs`
  (`WarpServerConfig::production()`). `--server-root-url` and
  `WARP_SERVER_ROOT_URL` exist but the OSS channel ignores them
  (`crates/warp_core/src/channel/mod.rs`, `allows_server_url_overrides`).
- A `skip_login` cargo feature creates a fake user, but it makes every
  authenticated request fail on purpose
  (`crates/warp_server_client/src/auth/session.rs`).
- The agent: the client POSTs a protobuf `Request` to
  `{server}/ai/multi-agent` and reads server-sent events, each a
  base64url-encoded protobuf `ResponseEvent`
  (`crates/warp_multi_agent_client/src/lib.rs`). The stream is
  `StreamInit`, then `ClientActions`, then `StreamFinished`. Each request
  carries the full task history (`TaskContext.tasks`), so the server does
  not have to store conversations. Tool calls come back to the client,
  which executes them and sends results in the next request.
- The protocol is public: about 4,900 lines of proto, roughly 35 tool
  types (`task.proto`).
- Prompts, the agent loop and context management are not public. We write
  our own.
- Other calls the client makes to the server: a GraphQL API (about 48
  queries and 81 mutations, plus subscriptions over a websocket) and small
  HTTP endpoints under `/ai/` such as `generate_input_suggestions`,
  `generate_block_title`, `predict_am_queries`,
  `generate_am_query_suggestions`, `relevant_files`,
  `generate_code_review_content`, `transcribe`, and
  `/ai/passive-suggestions`.
- The available models come from the server (GraphQL
  `get_feature_model_choices`).
- Warp's built-in "custom endpoint" feature is routed through Warp's server
  and rejects local addresses. We do not use it.
- Warp can host CLI agents such as Claude Code in a terminal
  (`app/src/terminal/cli_agent.rs`). How much of that needs the server is
  not yet verified.

## Approaches

**A. Companion server (chosen).** A separate single binary speaks Warp's
server protocol and holds the agent loop, prompts, model list and provider
keys. The client patch is small. Runs on the same machine or once on the
LAN. Cost: a second component, and it must answer Warp's non-agent calls
too.

**B. Agent inside the client.** No second process, but a large, deep patch
that is hard to keep in step with upstream, and no central option. The Zap
fork (formerly OpenWarp) offered custom providers this way and was archived
in November 2026.

A later decision inside A: features Warp stores as Drive objects (rules,
profiles, MCP definitions) could be kept local-only in the terminal,
stored by the server, or dropped. The owner chose a full server-side Drive
over the smaller local-only patch.

**C. CLI agents only.** Turn Warp's agent off and run Claude Code and
similar tools in the terminal. Smallest patch, but no native agent,
suggestions or block titles on the user's models.

The owner picked A: it matches "central in the LAN or local single binary
with config", keeps keys out of the terminal, and keeps the fork small.

## Design

Two deliverables: a patched terminal and a companion server.

```
 terminal (patched warp-oss)                companion server
 ┌───────────────────────────┐   HTTP/SSE   ┌──────────────────────────┐
 │ UI, blocks, tool execution │ ───────────▶ │ protocol front           │
 │ server address from config │ ◀─────────── │ agent loop + prompts     │
 └───────────────────────────┘              │ provider adapters        │
                                            └───────┬──────────┬───────┘
                                     OpenAI-compatible API   `claude -p`
                                     (Melious, local)        (subscription)
```

### Patched terminal

Kept as a short series of patches applied on top of a pinned upstream
revision, so moving to a newer upstream means re-applying patches, not
merging a diverged tree. As built (2026-12-21) the series has 12 patches
(`patches/0001` to `0012`) on pin `4fe8cfc`; 0011 and 0012 are agent
approval fixes (see "Decisions made while building step 4").

- **Server address.** Read from a setting and from `WARP_SERVER_ROOT_URL`.
  No default pointing at Warp; if unset, AI features are off and the
  terminal says why.
- **Account placebo.** A fixed local user, no login or onboarding screens,
  no account UI. Requests to the companion server go out with a shared
  token from config (see Security) instead of a Firebase token.
- **Features off.** Session sharing, teams, cloud agents, billing,
  referrals, autoupdate and Drive's sharing controls are turned off through cargo features and
  runtime feature flags where they exist, and their menu entries and panels
  hidden where flags alone leave them visible.
- **No calls out.** Telemetry, crash reporting, Firebase, update checks and
  experiment fetches are removed or compiled out, not left to fail. The
  separate addresses in the OSS config for session sharing, Oz and
  Firebase (`crates/warp_core/src/channel/config.rs`) are removed (my
  call). The realtime websocket address is kept and pointed at the
  companion server, because Drive's live updates use it.
- **Arch package.** A PKGBUILD derived from the AUR `warp-terminal` recipe,
  applying the patch series. It installs under its own package and binary
  name so it can sit next to an official Warp install.

### Companion server

A single Rust binary with one TOML config file. Rust because the protocol
crate (`warp_multi_agent_api`) is published as Rust and can be used
directly.

- **Protocol front.** Serves the endpoints the patched client still calls:
  `/ai/multi-agent`, `/ai/passive-suggestions`, the small `/ai/*` helpers,
  and the GraphQL operations the client needs to start and to list models.
  Everything belonging to a disabled feature gets a harmless empty or
  "not available" answer. Anything unknown is logged, so missing pieces
  show up during use.
- **Drive store.** Implements the personal part of Warp's object API so
  the stock Drive UI and sync code in the terminal work unchanged:
  - create, update, move, trash, untrash, delete, empty trash and bulk
    create for notebooks, workflows, folders and generic string objects
    (the container Warp uses for rules, profiles, MCP definitions,
    prompts, environment variables and synced settings);
  - fetching one object and fetching everything changed since a given
    time, which is how a terminal catches up after being offline;
  - notebook edit locks (grab and give up);
  - the `get_warp_drive_updates` websocket subscription, so a change made
    in one terminal appears in the others;
  - revision checks, so two terminals editing the same object get Warp's
    normal conflict handling instead of silent overwrites.

  Objects are stored in one SQLite file in a state directory of its own,
  not next to the config: the service unit keeps the config directory
  read-only. The file is `[drive] database` if set, else
  `$STATE_DIRECTORY/drive.sqlite` (the unit's `StateDirectory=`), else
  `$XDG_STATE_HOME/warp-local-server/drive.sqlite`, else
  `~/.local/state/warp-local-server/drive.sqlite`. The catch-up answer
  reports an object deleted only if the store holds a tombstone for it; a
  uid the server has never seen is left alone, so a terminal that was used
  with another server, or whose server database was replaced, keeps its
  objects. Everything is owned by the single placebo user. The reference for expected behaviour
  is the client code (`app/src/server/server_api/object.rs`,
  `app/src/server/sync_queue.rs`) and upstream's test double
  (`app/src/server/cloud_objects/fake_object_client.rs`).
- **Agent loop.** Turns the request's task history into a model
  conversation, calls the model with Warp's tools described as functions,
  streams text and tool calls back as client actions, and finishes the
  stream. It keeps no conversation state between requests (the Drive
  store is the server's only persistent state). Covers context
  limits by summarising older history.
- **Prompts.** Our own, stored as editable files next to the config so they
  can be tuned without rebuilding. One set to start with, with per-model
  overrides possible.
- **Provider adapters.**
  - *OpenAI-compatible:* base URL, key and model list per provider in the
    config. Covers Melious and local providers.
  - *Claude Code:* starts `claude -p` with streaming JSON output and its
    built-in tools turned off, and offers it Warp's tools through an MCP
    bridge inside the server. Claude Code does the reasoning; commands and
    file edits still run in the user's terminal as normal Warp blocks with
    the usual approval prompts. `claude` must be installed and logged in on
    the machine that runs the server.

    The calls below are mine, not agreed with the owner:
    - This adapter is the one exception to "no state between requests".
      The server keeps the running `claude` process in memory per
      conversation, because a tool call has to stay open while the
      terminal executes it and sends the result in a new request.
    - If that process is gone (server restart, conversation resumed later
      or from another machine, history edited or forked in the UI), the
      server starts a fresh `claude` session and replays Warp's task
      history to it as text. This is lossy and costs quota, but needs no
      session files and works from any machine. The early experiment must
      cover this path as well.
    - Claude Code keeps its own system prompt, with ours appended. Its
      CLAUDE.md files and memory on the server machine are not loaded;
      project rules reach it through the context the terminal sends.
- **Model picker.** The list the terminal shows is built from the config:
  every configured model from every provider, with one marked default.
  Cheap models can be assigned to suggestions and block titles.

- **Packaging** (my call). A second Arch package with a systemd user unit,
  not a system service: the Claude Code adapter needs to run as the account
  that is logged in to `claude`, with that home directory. Config lives
  under `~/.config`. On a headless LAN machine the user enables lingering
  for that account.

### Security

The server holds provider keys and can cause commands to be proposed in the
user's terminal, so it must not be open to the LAN.

- Listens on localhost by default.
- When bound to a LAN address, it requires a shared token set in the config
  and in the terminal's settings.
- Transport encryption on the LAN is left to the user's setup (for example
  a reverse proxy or a VPN); the server speaks plain HTTP.

### Several client machines

One server serves several terminals for the same person. Agent requests
carry their own history, so conversations are not shared; Drive content
and synced settings are shared through the Drive store. Running one server
per machine instead still works but gives each machine its own Drive. With the Claude
Code provider, `claude` runs on the server machine under that one login.
If this proves awkward, the fallback is one server per machine with the
same config, which needs no extra design.

## Build order

Each step is usable by itself.

1. **Patched terminal and package.** No login, features hidden, no calls to
   Warp, configurable server address. AI is simply off at this point.
2. **Server with a basic agent.** OpenAI-compatible providers, model
   picker, and the core tools: run command, read files, edit files, grep,
   file search.
3. **Drive store.** Objects, folders, trash, catch-up sync, then live
   updates and edit locks. Comes before the remaining agent work because
   rules, profiles and UI-configured MCP servers depend on it.
4. **Remaining tools and extras.** MCP tools, long-running commands, plans,
   todos, ask-user questions, subagents where practical; input suggestions,
   block titles, passive suggestions; prompt tuning.

   *Done 2026-12-21* (plan `docs/superpowers/plans/2026-12-20-agent-extras.md`).
   Supported: attached blocks, selected text, `@` references and images
   (images for models marked `vision`); Warp Drive rules in the system
   message, bounded by the model's window; MCP tools of servers the
   terminal runs (at most 64 offered, `read_mcp_resource` for listed
   resources); input to running commands (line, key and block modes, at
   most 1 024 bytes a write); a prompt typed while a command runs, answered
   in a CLI sub-task the server opens and later closes with a transcript;
   plans (synced to Drive by the terminal) and todo lists; questions to the
   user; `/compact` and automatic summarising; token usage for the context
   ring (the provider's counts, else an estimate); the one-shot helpers
   (next command, prompt suggestion, `#` command search, workflow autofill,
   commit and pull request text, conversation titles, rename); prompt and
   tool wording tuned on glm-5.3 and deepseek-v4.1-flash, every real
   scenario passing twice on both. Never offered to the model (every other
   protocol tool type, listed in the server's `NOT_OFFERED` and checked
   against the protocol by a test): codebase search, the old file glob,
   suggested plans, prompts and new conversations, opening code review
   and review comments, project setup, handing a running command to the
   user, sub-agents as a model tool, orchestration (run agents, wait for
   events, agent-to-agent messages), computer use, recording, artifact
   uploads, fetching another conversation, skills. The server has no web
   search tool, so the profile's web search switch does nothing. Answered
   with "nothing" or not wired: voice input, passive suggestions,
   shared-block titles, cloud conversations.
5. **Claude Code provider.**

### Decisions made while building step 4

These changed defaults or scope against the text above; the product
follows them.

- **Automatic helpers off by default.** The next-command and
  prompt-suggestion helpers fire after every command and send the last
  commands and their output unasked, so they run only with
  `[helpers] automatic = true`; `[helpers] enabled` (on) stays the master
  switch for the helpers the user triggers.
- **Pull request text off by default.** The terminal publishes the
  generated title and description with `gh pr create` without showing
  them, so `[helpers] pr_text` defaults to false and the terminal falls
  back to `gh pr create --fill`.
- **"Always allow" starts unticked.** Upstream pre-ticks the box on the CLI
  view's card for input to a running command, and the first decision on
  it set the active profile's `write_to_pty` to always allow for every
  conversation. Patch 0012 starts it unticked on every new card and
  persists it only on Allow with the box ticked. Patch 0011 adds the
  approval card for such input on the main task, which upstream did not
  render. These are the two client patches added in this step.
- **CLI sub-task added.** A prompt typed while a command runs is answered in
  a CLI sub-task (the terminal shows nothing of an answer on the root task
  in that case), which the server opens and closes itself. The fuller CLI
  "Full Terminal Use" agent and sub-agents stay out of scope.

**Early experiments, before committing to steps 2, 3 and 5.** Both are
throwaway:

- Confirm a minimal server can make the stock agent UI show a streamed
  reply and one tool call.
- Confirm the stock Drive UI accepts a minimal store: create one workflow,
  restart the terminal, and see it come back.
- Confirm `claude -p` with built-in tools off will call tools offered over
  MCP and that a call can be held open while the terminal executes it.
  This is the least certain part of the design. If it does not work, the
  fallback for Claude is to host Claude Code as a CLI agent in the
  terminal, outside the companion server.

## Left to the builder

- Which upstream revision to pin. My call: start from current `main`,
  because the findings above and the protocol revision match it; fall back
  to the June 2026 stable tag if `main` does not build as `warp-oss`.
  Re-verify the file references above against the pinned revision.
- The exact list of GraphQL operations and HTTP endpoints the patched
  client still calls, found by running it against a logging stub.
- Which features are switched by cargo feature, which by runtime flag, and
  which need a code patch.
- Package and binary names. My call: `warp-local`, with its own desktop
  entry; icon unchanged while it stays private.
- Server crate layout, HTTP framework, config schema details, prompt
  wording.
- Which of the less common tools (computer use, recording, artifacts,
  agent-to-agent messaging) to support; default is to report them as
  unavailable.
- Voice transcription: off unless a configured provider offers it.

## Open risks

- The server's real behaviour is only documented by the protocol and by
  what the client accepts. Expect trial and error to match what the UI
  needs.
- Quality with our own prompts on GLM and DeepSeek will differ from Warp's
  tuned agent.
- Drive is the largest single addition: roughly 20 object operations plus
  a websocket subscription, with behaviour inferred from the client. It
  also makes the server stateful, so it needs backups like any data store.
- Upstream can change the protocol or move features between client and
  server at any time; each upstream bump needs a check.
- Build time and size: about 1.9 million lines of Rust.
