# Drive Store Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The companion server stores the owner's Warp Drive (notebooks, workflows, folders and the generic string objects that carry rules, profiles, MCP servers, prompts, environment variables and synced settings) so the terminal's stock Drive works unchanged, survives restarts and updates live between the owner's terminals.

**Architecture:** A `drive` module in the existing server keeps every object in one SQLite file and answers the terminal's Drive GraphQL operations from it. Change detection is server-side: each object carries a revision and a metadata timestamp taken from one strictly increasing microsecond clock, and the catch-up poll compares the version vector the terminal sends with what is stored. A websocket endpoint on the same path speaks `graphql-transport-ws` and pushes every committed change to all connected terminals.

**Tech Stack:** as plan 2 (Rust 1.100.1, axum 0.8, tokio, serde), plus `rusqlite` with the `bundled` feature (no system SQLite needed), axum's `ws` feature, `rand` for object ids. Checks run in the `warp-local-build` container through `scripts/in-container.sh`; one cargo process at a time.

**Spec:** `docs/superpowers/specs/2026-12-13-warp-local-design.md` (goal 5, "Drive store", build order step 3). Wire facts come from two research notes, cited below as *ops §N* (`docs/research/drive-object-operations.md`) and *sync §N* (`docs/research/drive-sync-notes.md`). Read ops §0 and sync §0 before any task. Both notes were written from source, not from a running system; Task 3 checks them against the real terminal and its findings override the notes.

## Findings from the first Drive run (Task 3)

Runs of 2026-12-20: `scripts/e2e-drive.sh create restart relaunch` (all passed), the release terminal and server, the capture under `build/e2e-drive/<phase>/graphql.jsonl`. Two side experiments used a small proxy in front of the server (kept under `build/`, not committed): `build/omit/` (null keys stripped from poll answers) and `build/wsprobe/` (a stub that accepts the websocket and logs the first frames, authorization value redacted). These findings override the notes; the notes' UNKNOWN lists say which items they answer.

1. **The server's answers are accepted as they are.** Every Drive operation answered by Task 2 (`GetUpdatedCloudObjects`, `BulkCreateObjects`, `CreateWorkflow`, `CreateNotebook`, `UpdateNotebook`, `GetCloudEnvironmentsQuery`, `GetWorkspacesMetadataForUser`) decoded without a warning; both objects are listed in the panel without an error mark, come back into an empty home from the server (restart) and keep an edit across a relaunch. No wire shape had to change.
2. **Timestamps (ops UNKNOWN 1).** All 36 timestamps the terminal sent in the runs are `YYYY-MM-DDTHH:MM:SS.ffffffZ`, each an exact echo of one the server issued. The client serialises them with chrono's serde (`SecondsFormat::AutoSi`, `Z`), which writes 0, 3, 6 or 9 fraction digits, so a value whose microseconds end in `000` comes back as `.123Z` and a whole second without a fraction. The server parses any RFC 3339 form and compares instants (Task 1 `wire_format_has_six_fraction_digits_and_z`), so nothing changes. Microsecond round trips work: the relaunch poll listed six unchanged objects and got none back.
3. **Omitted nullable keys are not accepted (ops UNKNOWN 2).** With every `null`-valued key removed from the poll answer the terminal logged `Failed to deserialize GraphQL response ... missing field `folderUids`` for all four attempts (`Retries exhausted`). Always send every selected key; Task 2 already does.
4. **What a fresh profile creates by itself (sync UNKNOWN 9, ops UNKNOWN 14).** Right after the first successful poll of an empty store the terminal sends two `BulkCreateObjects`: `JsonPreference` objects `TelemetryEnabled`, `CrashReportingEnabled`, `CloudConversationStorageEnabled` (one request) and `CustomSecretRegexList` (0.8 s later), each with a `Client-<uuid>` id, `entrypoint: "Unknown"` and `uniquenessKey: {"key": "Global_<name>", "uniquePer": "User"}` (log: `Warp Drive privacy preferences are not set, syncing local PrivacySettings values ...`). No execution profile, MCP or other object; other settings wait (`Waiting to sync legacy cloud preference ... until it is explicitly set`). A second fresh home against the same server (restart) creates nothing.
5. **When the websocket opens.** Fresh profile: 16 ms after the first `BulkCreateObjects` was answered. Fresh home, server with objects: right after the first poll. Home with cached objects: at start, before the poll. On 404 the terminal retries after about 25-40 s (`websocket connection failed to connect or finished with an error; trying again: ... 404`).
6. **Websocket handshake and first frames (sync UNKNOWN 2, 11).** The upgrade (server log at debug, `upgrade_attempt`) carries exactly `connection: Upgrade`, `host: 127.0.0.1:8787`, `sec-websocket-key`, `sec-websocket-protocol: graphql-transport-ws`, `sec-websocket-version: 13`, `upgrade: websocket`: no `Authorization`, `Origin` or `User-Agent`. Against the stub: `connection_init` has `"payload": {}` without a token and `{"authorization": "Bearer <token>"}` (lower-case key) with `WARP_LOCAL_TOKEN` set; then `subscribe` with `"id": "0"`, payload keys `query`, `variables` (`null`), `operationName` (`"GetWarpDriveUpdates"`), query 13 301 bytes. The client sent no ping in 20 s. After the ack it logged `Initial websocket connection established; skipping out-of-band refresh.`
7. **Edit access (ops UNKNOWN 12).** `GrabNotebookEditAccess` (`{"input": {"uid": ...}}`) is sent once when a notebook pane is restored in editing mode at start (`Optimistically grabbing edit access, already the editor`); on 404 it is retried three times (about 0.5, 1 and 2 s later), then `Not retrying. Edit access still granted on client.` with no visible effect. Creating a notebook and re-focusing an open one send nothing; `GiveUpNotebookEditAccess` was never sent (the runs end by killing the terminal).
8. **Trash (unanswered until Task 4).** `TrashObject` sends `{"input": {"uid": "<workflow uid>"}}`. The panel drops the item at once with a "Workflow moved to trash / Restore" toast; on 404 the request is retried three times (0.5, 1, 2 s), then an error toast "Failed to trash workflow" appears and the workflow is back in the panel.
9. **Objects created in an earlier session are listed with `permissionsTs: null`.** After `CreateWorkflow` and `BulkCreateObjects` the terminal does not store the permissions timestamp of the answer, so the next session's first poll lists those objects with `permissionsTs: null` and the server's "null differs" rule sends them back once (relaunch-edit: 5 listed, 5 returned; the next poll: none). Harmless here, but an object that has unsent edits at that moment would be put into conflict. Task 4 Step 1 now covers it.
10. **Notebook creation.** `CreateNotebook` goes out on the first character typed into the title (`title: "e"`, `data: ""`); typing then produces `UpdateNotebook` calls about 2 s apart, each with `revisionTs` equal to the previous answer's.
11. **The share onboarding block appears** in the terminal pane after the first object is created ("Sharing in Warp Drive ... Share e2e-workflow"; sync UNKNOWN 20). Nothing was clicked, and no sharing operation was sent. Task 7 removes it.
12. **`GetAICreditAvailability`** is sent twice per start and gets 404 (`Failed to refresh AI credit availability: received non-OK response code 404`); no banner, no further retries in the run. Answered since the follow-ups to the final review (`server/src/graphql.rs`) with `available: true`, `denialReason: "NONE"`, `creditSource: null` (no Warp credit source, as for a BYO key; `available: true` makes the prompt alert `NoAlert` and hides the buy-credits banner, `prompt_alert.rs`, `request_usage_model.rs`). In the installed check of that wave the 16 requests were answered 200 and neither `Failed to refresh AI credit availability` (terminal) nor `unhandled ... GetAICreditAvailability` (server) was logged.

## Findings from the trash runs (Task 4)

Runs of 2026-12-20: `scripts/e2e-drive.sh create restart trash` and `create restart relaunch` (all passed), capture under `build/e2e-drive/<phase>/graphql.jsonl`.

13. **The answers of Task 4 are accepted as they are.** `TrashObjectOutput`, `UntrashObjectOutput` (metadata with `trashedTs: null`), `DeleteObjectOutput` and `UpdateNotebookEditAccessOutput` decoded without a warning; toasts "Workflow trashed", "Workflow restored", "1 object deleted forever"; a relaunched terminal lists the workflow only. No wire shape had to change.
14. **Edit access (ops UNKNOWN 12, more).** `GrabNotebookEditAccess` is now answered and sent exactly once per restored editing notebook (no retries; finding 7). `GiveUpNotebookEditAccess` is sent when a notebook pane leaves editing mode (the pencil beside "Editing") and when a notebook open in editing mode is trashed; in the second case it goes out together with `TrashObject`. If the give-up is answered first, its metadata (`trashedTs: null`) replaces the terminal's optimistic trashed state (`store_metadata_update` applies it unconditionally): the server holds the notebook trashed, the terminal shows it untrashed and missing from the Trash view until the next poll (seen once in four runs). Nothing the server can do in that answer; a live `ObjectMetadataUpdated` with the trash's newer `metadataLastUpdatedTs` repairs it, so Task 6 must push metadata changes to the terminal that made them too. `ui-drive-trash.sh` leaves editing mode before trashing to keep the run deterministic.
15. **Finding 9 is closed.** The first poll of the trash run listed 6 objects, 5 of them with `permissionsTs: null`, and got none back (Task 3: 5 returned).
16. **A deleted notebook's restored pane** comes back as an empty "Untitled" notebook pane; nothing is sent for it.
17. **UI scripts:** a trashed workflow's open pane gets a "moved to trash / Restore" banner that moves its "Add environment variables" button under the old focus click (800, 500), which then opened a new environment-variables pane in the relaunch run. `focus_window` now clicks into the terminal pane (1100, 300); the phases check that no `CreatePersonal...` action is dispatched.

## Findings from the websocket run (Task 5)

Run of 2026-12-20: `scripts/e2e-drive.sh create` (passed) against the Task 5 endpoint, plus `tools/drivecheck/drivecheck.py listen` against the release server.

18. **The terminal accepts the handshake, the ack and the nudge.** `warp.log`: `Attempting to start websocket connection in CloudObjects::Listener`, `Initial websocket connection established; skipping out-of-band refresh.`, `Received TeamMembershipsChanged message in CloudObjects::Listener`, then `fetching updated cloud objects`; the capture shows the nudge's `GetWorkspacesMetadataForUser` and `GetUpdatedCloudObjects` right after. No `websocket connection failed`. Killing the terminal ends the socket (`drive_ws closed by the client`).
19. **Keep-alive (sync §4.7, from the vendored graphql-ws-client 0.11.1 source).** The library answers a protocol `{"type":"ping"}` with `{"type":"pong"}`, both while waiting for the ack (`next/builder.rs`) and afterwards (`next/actor.rs`, `Event::Ping => graphql_pong()`); websocket Ping frames are passed up as `Message::Ping` and ignored by the actor, the Pong frame coming from tungstenite. The server therefore sends protocol pings every 25 s; any frame from the client counts as an answer. The library never pings on its own (keep-alive off), as finding 6 saw.

## Findings from the live-update runs (Task 6)

Runs of 2026-12-20: `scripts/e2e-drive.sh live reconnect conflict` (two terminals on displays :98 and :97 with homes `build/e2e-drive/home-a`, `home-b`; one terminal and `tools/drivecheck/drivecheck.py update-notebook` for the conflict), outputs under `build/e2e-drive/{live,reconnect,conflict}/` and the copies `build/e2e-drive-task6-*`.

20. **Pushes are accepted, and the terminal logs them under its own names.** `warp.log` says `Received ObjectContentChanged message in CloudObjects::Listener` for a pushed `ObjectContentUpdated` and `Received ObjectMetadataChanged message` for `ObjectMetadataUpdated` (the variant names of the client's `ObjectUpdateMessage`); the names in Task 6 Step 3 never appear, so the `live` phase checks the logged names. Terminal B logged the create in the same second as A typed the title and listed the notebook; it logged A's trash within a second and dropped it from its panel. No decode warning in any run. A receives its own pushes too (no echo suppression, finding 14).
21. **Echo before answer (sync §6, UNKNOWN 12) and the 200 ms push delay.** An echo of a terminal's own create or update that arrives after its answer is ignored (`in memory revision is greater or equal to metadata from update, ignoring`). With the 200 ms delay (2 runs, 8 echoes) and with a 0 ms delay on a task (3 runs, 12 echoes) every echo came after the answer. With the publish done synchronously in the handler (1 run) one of 4 echoes (an `UpdateNotebook` sent together with the title update) overtook its answer and was applied (no "ignoring" line); no duplicate or banner was visible, but for a create the notes expect a duplicate. The delay stays (`http::PUSH_DELAY`, `push_is_not_sent_before_the_http_answer_is_ready`). A's panel never showed a second copy (`live-a-0-title.png` 0.5 s after the create, `live-a-1-created.png`). Changes of one request, and of requests answered one after another, are pushed in commit order; two concurrent requests (the give-up and trash of finding 14) may be pushed in either order, which the terminal's timestamp checks make harmless.
22. **A pushed content update replaces an open notebook's editor, and unsaved typing is lost silently.** `notebook.rs` `handle_notebook_updated` resets the editor (`reset_with_markdown`) on every server update of the open notebook; typed text waits up to 2 s (`SAVE_PERIOD`) before it is saved, and the object counts as having pending changes only while a save is in flight. First conflict run (server pushing every content change): the terminal had typed "terminal edit line ty" when `drivecheck` saved; the push replaced the editor, the typing went on into the new text and the terminal saved "drivecheck textped while another writer saves" with the new revision, accepted; no banner (`build/e2e-drive-task6-conflict-1/`). Every terminal is the same user (sync §0.8), so the edit lock does not keep the other writer out. **Server change (fix round 1 of the review):** grabs and give-ups are counted per notebook, in memory (`DriveStore::hold`/`release`; every terminal is the same user, so a single flag let the first give-up release a notebook another terminal was still editing). While the count is above 0 the stored flag (and `currentEditorUid` on the wire) says held, and the notebook's content changes are not pushed (`http::is_pushed`). A grab pushes nothing: a pushed "editor: test_user_uid" makes every terminal believe it holds the notebook, and one that views it then sends a give-up when its pane closes (`notebook.rs` `on_detach` -> `try_give_up_edit_access`, which gives up whenever the local editor is the current user). A give-up that leaves other holds changes nothing stored, pushes nothing, and answers `currentEditorUid: null`: the terminal applies the answer unconditionally (`store_metadata_update`), and if told it still held the notebook it would give up again on closing the pane and release the other terminal's hold. The give-up that brings the count to 0 clears the flag (new metadata timestamp) and pushes the content, then the metadata. Fix round 2: the creating terminal marks itself as the editor without a grab (`update_manager.rs` `create_object` sets `current_editor_uid` to the user; a grab needs a server id, `update_manager.rs:4073`) and gives the notebook up when the pane closes (finding 23 saw that give-up live), so a successful `CreateNotebook` from the pane stores the notebook held and counts one hold. Fix round 3: only creates that come from the pane count it, an allowlist: `entrypoint: "Unknown"` with a null `aiDocumentId` (the pane's first save of a new notebook and "copy to personal", `notebook.rs`, both send `Unknown`; the captured terminal creates did). An agent's plan document (`ai_document_model.rs`, `Unknown` with an `aiDocumentId`, updated repeatedly afterwards), an import (`drive/import/queue.rs`, `ImportModal`) and `drivecheck` or other tools (`DriveIndex`, which the terminal sends for no notebook create; `ManagementUI` maps to it) open no pane and send no give-up, so they are created unheld and their later updates are pushed. Its answer names the editor (the creator believes so anyway); its push names no editor, like a grab that pushes nothing, so other terminals list the new notebook without believing they hold it. The create is pushed, the creator's later saves are not until it releases the notebook: in the live run B lists the notebook under the title it had at the create, the part of "e2e-live" typed when the pane first saved ("e", "e2" and "e2e" seen in different runs) and gets the full content when A's give-up (sent with the trash) releases it. `BulkCreateObjects` carries generic string objects only (no notebooks), so it counts no holds; a create returned again for a known client id counts nothing more. Counts start at 0 and the stored flags are cleared when the server starts, and both are cleared when the last websocket connection closes (bounding holds left by killed terminals); neither clearing bumps a timestamp, since nobody is connected to be told. Rerun: the terminal's save with the old revision was answered `NotebookUpdateRejected`, the pane shows "This notebook could not be saved because changes were made while you were editing. Please copy your work and refresh." with Copy All / Refresh and the terminal's text, the server holds the `drivecheck` text; neither edit vanished. After the rejection the pane takes no further typing (visible, not silent). Limits (each can release a hold early, which is the unsafe direction, unless noted): (1) a poll that returns a held notebook (its metadata changed) gives a terminal that is only viewing it the owner as editor, and that terminal's later pane close sends a give-up; a pushed trash or move of a held notebook does the same; (2) a give-up whose answer was lost is retried by the client and subtracts twice (a retried grab adds twice, the safe direction); (3) after a server restart, or once every connection has closed, terminals still editing a notebook hold nothing (they do not grab again on reconnect), so two of them editing the same notebook are unprotected until one reopens it; a terminal killed while editing keeps its hold until the last connection closes, holding back that notebook's content pushes (polls still deliver them; the safe direction). The check that no connection is left and the clearing run under the store lock, so a grab that arrives between the last close and the clear keeps its hold when its terminal has connected meanwhile (`DriveStore::clear_holds_if`); a grab from a terminal whose websocket is down is cleared with the rest. (4) A creator that closes the new pane before the create is answered never sends the give-up (`give_up_notebook_edit_access` returns early while the id is still a client id, `update_manager.rs:4150-4153`), so its hold is stranded. (5) A pane create of a copy of an agent's plan document carries its `aiDocumentId` and counts no hold, but the pane still gives it up when it closes, which can release another terminal's hold on that copy. (6) Not a release but the same loss: a poll (the terminal's periodic catch-up every 10-12 minutes, or the one after a reconnect) returns a held notebook's newer content like any other object, so it reaches a second terminal that has the same notebook open for editing, resets that editor and can drop its last couple of seconds of typing. Any stranded hold (4, a killed terminal in 3) means that notebook's text reaches other terminals by poll (10-12 minutes) or once every connection has closed, not live.
23. **Opening a notebook from the panel takes edit access.** The conflict run's terminal sent `GrabNotebookEditAccess` when it opened e2e-conflict (created by `drivecheck` before the terminal started); the pane opened in Editing mode. In the live run A created the notebook (no grab) and trashed it while editing: it sent `TrashObject`, then `GiveUpNotebookEditAccess`, which changed nothing (not held) and pushed nothing; A's panel and Trash state stayed correct.
24. **Keep-alive, live (finding 19 confirmed).** Both terminals stayed connected for 95 s while the server pinged every 25 s and would have dropped a silent peer at 75 s: `server-1.log` has no `missed ... pongs` line and no `drive_ws closed` before the shutdown, and neither `warp.log` has `Websocket for CloudObjects::Listener is done` before the stop.
25. **Server restart while terminals are connected** (figures from the run in `build/e2e-drive-task6-final.txt`, server stopped at 10:01:43Z). On SIGTERM each socket got `complete` and Close 1000 (`drive_ws closed code=1000 reason=server shutting down`). Each terminal logged `Websocket for CloudObjects::Listener is done; restarting after 0s.`, tried at once and found the port closed: `CloudObjects::Listener: websocket connection failed to connect or finished with an error; trying again: failed to create websocket connection: IO error: Connection refused (os error 111)`, once per terminal. 27.7 s (A) and 30.7 s (B) later: `Websocket reconnected after 27.689096223s, within the 60s refresh threshold; skipping out-of-band refresh.`; both were acknowledged by the new server 31 s after the stop (two earlier runs: 33.6/33.9 s and 32.6/26.0 s); the server's nudge (`Received TeamMembershipsChanged message`) then made it poll, and a create made after the restart reached both. That retry line necessarily contains "websocket connection failed" whenever the port is closed, so the `reconnect` phase reads Step 5's "no `websocket connection failed` report" as: no final report (`CloudObjects::Listener websocket connection failed`, `report_error!` after the sixth failure in a row), a new connection (`Websocket reconnected after`) within 60 s of the stop, and the retry lines counted and printed. A restart spends one failure of the six-failure budget; the successful reconnect resets it.
26. **Two fresh profiles at once.** Both terminals of the live run sent `BulkCreateObjects` for the same preference uniqueness keys (finding 4); the later one got the unique key conflict (`Failed to bulk create generic objects because of a unique key conflict`, `Removing object ClientId(...) after unique key conflict`) and received the other's preferences by push. Nothing visible. The second terminal in one container also logs `Failed to bind local HTTP server on 127.0.0.1:9282: Address already in use` (the terminal's own local server; nothing to do with this one).

## Global Constraints

- All plan 2 constraints stay in force: token rules, no secrets in logs, no outbound connection except to configured providers, unknown operations get 404 and one `unhandled` log line.
- The Drive store is the server's only persistent state. One SQLite file; nothing else is written to disk. One exception: the opt-in debugging capture `WARP_LOCAL_SERVER_CAPTURE_DIR` (Task 3), which logs a startup warning, writes no headers and is unset in every package and unit file.
- Everything is owned by the one local user. Owner and space on the wire are always `{"uid":"test_user_uid","type":"User"}`; `creatorUid`, `lastEditorUid` and `currentEditorUid` are `"test_user_uid"` or null. Never return `type: "Team"` and never report a workspace or team (ops §7, sync §3).
- Object uids are 22 characters from `[A-Za-z0-9]`, random, unique across all object kinds (ops §6).
- Every timestamp the server issues comes from one clock: microsecond precision, strictly greater than any timestamp issued before, also across restarts. Wire format `YYYY-MM-DDTHH:MM:SS.ffffffZ` (ops §0.4, §5.1).
- An update whose `revisionTs` is set and differs from the stored revision is rejected with the stored object; an update with `revisionTs` null is accepted (ops §5.1). No silent overwrite otherwise.
- A mutation's change is committed to SQLite before its HTTP answer is sent, and pushed to websocket clients only after commit.
- The server never tells a terminal to delete an object it has no record of deleting: `deletedObjectUids` lists only uids with a tombstone (my call, against ops §5.4 rule 3; see Review Focus 1).
- Object content (notebook text, workflow JSON, generic string object models) is opaque to the server and never logged, at any log level.
- Operations that involve other people answer with a `UserFacingError` saying "Not available on this server." (sync §9).
- Dispatch on the `op` query parameter; never parse the GraphQL query text (ops §1).
- Client patches stay in the `patches/` series (currently 0001-0009), exported with `scripts/export-patches.sh`.
- Commits end with `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.

## Review Focus

1. **A terminal that was used with another server, or whose server database was replaced, polls for the first time.** It lists uids the server does not know. The owner expects to keep those objects locally, not lose them. Test in Task 2 (`unknown_uids_without_a_tombstone_are_not_reported_deleted`).
2. **Two terminals edit the same notebook.** The second save must be rejected with the stored copy so the terminal shows its conflict banner; neither edit may vanish silently. Tests in Task 2 (`stale_revision_is_rejected_with_the_stored_object`) and Task 6 (two-terminal run).
3. **The server restarts while terminals are connected.** Timestamps issued after the restart must still be greater than all earlier ones, objects must all come back, and terminals must reconnect without using up their six-failure budget. Tests in Task 1 (`clock_resumes_above_stored_timestamps`) and Task 5 (`shutdown_sends_complete_then_close`).
4. **A folder with nested content is deleted or the trash is emptied.** Every descendant must be listed in the answer and removed; a child left behind is an orphan the terminal cannot show. Test in Task 4 (`deleting_a_folder_lists_every_descendant`).
5. **A create is sent twice because its answer was lost.** For generic string objects, which carry a client id, the second request must return the first object, not a duplicate setting or profile. Test in Task 2 (`repeated_create_with_the_same_client_id_returns_the_first_object`).

## File Structure

```
server/src/drive/mod.rs        DriveStore: open, the operations as Rust methods, error type
server/src/drive/schema.rs     table definitions and migration by user_version
server/src/drive/clock.rs      the strictly increasing microsecond clock, Timestamp type
server/src/drive/ids.rs        object uid generation and validation
server/src/drive/model.rs      ObjectKind, StoredObject, Metadata, ActionRecord, Change
server/src/drive/wire.rs       JSON for the shared fragments (object, metadata, permissions)
server/src/drive/ops.rs        one handler per GraphQL operation: variables in, JSON out
server/src/drive/hub.rs        broadcast of Change values to websocket connections
server/src/drive/ws.rs         graphql-transport-ws endpoint
server/src/graphql.rs          (modify) hand Drive operations to drive::ops
server/src/http.rs             (modify) websocket route, request size, AppState.drive
server/src/config.rs           (modify) [drive] section
server/tests/drive.rs          HTTP-level tests of the operations
server/tests/drive_ws.rs       websocket tests
scripts/e2e-drive.sh           two headless terminals against one server
scripts/ui-drive-*.sh          UI steps for the Drive runs
tools/drivecheck/              small Python client used by checks (GraphQL + websocket)
```

Tests of a module live beside it as `*_tests.rs`, as in the rest of the server.

---

### Task 1: Store core

**Files:**
- Create: `server/src/drive/{mod,schema,clock,ids,model}.rs` and their `*_tests.rs`
- Modify: `server/Cargo.toml`, `server/src/lib.rs`, `server/src/config.rs`, `server/config.example.toml`, `server/src/main.rs`

**Interfaces:**
- Produces:
  - `Timestamp(i64)` (microseconds since the epoch) with `to_wire() -> String`, `parse_wire(&str) -> Option<Timestamp>` (accepts any RFC 3339 form, truncates below microseconds); `Clock::new(floor: Timestamp)`, `Clock::next(&self) -> Timestamp`.
  - `ids::new_uid() -> String`, `ids::is_valid_uid(&str) -> bool`.
  - `ObjectKind { Notebook, Workflow, Folder, GenericStringObject }`; `StoredObject { uid, kind, format: Option<String>, title: Option<String>, data: String, ai_document_id: Option<String>, uniqueness_key: Option<String>, client_id: Option<String>, parent: Option<String>, revision: Timestamp, metadata_ts: Timestamp, trashed_ts: Option<Timestamp>, current_editor: bool, actions_ts: Option<Timestamp> }`. `title` holds a notebook's title and a folder's name; `data` holds the notebook text, workflow JSON or serialized model; `parent` is a folder uid, null for the drive root.
  - `DriveStore::open(path: &Path) -> Result<DriveStore, DriveError>`, `DriveStore::open_in_memory()`. `DriveStore` is `Clone + Send + Sync`; every method is `async` and runs its SQL on `tokio::task::spawn_blocking` behind one mutex.
  - `DriveStore::insert(new: NewObject) -> Result<StoredObject, DriveError>`, `get(uid) -> Result<Option<StoredObject>, _>`, `all() -> Result<Vec<StoredObject>, _>`, `update_content(uid, kind, expected: Option<Timestamp>, title, data) -> Result<UpdateOutcome, _>` with `UpdateOutcome { Updated(StoredObject), Rejected(StoredObject), NotFound }`.
  - `DriveError { NotFound, UniqueKeyConflict, InvalidParent, Storage(String) }`.
  - Config: `Config.drive: DriveConfig { database: Option<PathBuf> }` and `DriveConfig::resolved_database() -> PathBuf`.

- [ ] **Step 1: Failing tests** in `clock_tests.rs`, `ids_tests.rs`, `mod_tests.rs`:
  - `clock_never_repeats_or_goes_back`: 10 000 calls to `next()` are strictly increasing, also when called from 8 threads.
  - `clock_resumes_above_stored_timestamps`: open a store on a temp file, insert an object whose timestamps are forced one hour into the future, reopen; the next insert's revision is greater.
  - `wire_format_has_six_fraction_digits_and_z`: `Timestamp(1_797_760_800_500_000).to_wire() == "2026-12-20T10:00:00.500000Z"`; `parse_wire` of that string, of `"2026-12-20T10:00:00.5Z"`, of `"2026-12-20T11:00:00.500000123+01:00"` all give the same value.
  - `uids_are_22_alphanumeric_characters`: 1 000 ids, each valid, all distinct; `is_valid_uid` rejects 21 and 23 characters, `-` and `Client-…`.
  - `inserted_object_is_read_back_after_reopen`; `update_with_matching_revision_bumps_revision_only`; `stale_revision_is_rejected_with_the_stored_object` (store unchanged); `null_expected_revision_always_updates`; `update_of_unknown_uid_is_not_found`.
  - `insert_under_a_missing_or_non_folder_parent_is_invalid_parent`.
  - config: `drive_database_defaults_to_the_state_directory` and `drive_database_can_be_set`.
- [ ] **Step 2: Run** `scripts/in-container.sh scripts/build-server.sh test`; the new tests fail to compile.
- [ ] **Step 3: Implement.** Schema (version 1): `objects` with the `StoredObject` columns, `uid` primary key, unique index on `uniqueness_key` where not null, unique index on `client_id` where not null, index on `parent`; `tombstones(uid primary key, kind, deleted_ts)`; `actions(object_uid, action_type, ts, processed_ts)`. Open with `journal_mode=WAL`, `synchronous=FULL`, `foreign_keys=ON`; create the parent directory with mode 0700 and the file with mode 0600. Migration is by `PRAGMA user_version`; a version higher than the binary knows is a startup error naming both numbers. The clock's floor at open is the greatest timestamp in any column of `objects`, `tombstones` and `actions`.
- [ ] **Step 4: Default path.** `resolved_database()`: the configured path; else `$STATE_DIRECTORY/drive.sqlite`; else `$XDG_STATE_HOME/warp-local-server/drive.sqlite`; else `~/.local/state/warp-local-server/drive.sqlite`. (The spec says "next to the config"; the service unit keeps the config directory read-only, so the data gets a directory of its own.) `main` opens the store before listening; a store that cannot be opened is exit status 2 with the path in the message. `--check-config` also prints `drive database: <path>` without creating it.
- [ ] **Step 5: Run** the server tests: all pass, no warnings. **Commit.**

### Task 2: Wire shapes and the sync-queue operations

**Files:**
- Create: `server/src/drive/{wire,ops}.rs`, `server/tests/drive.rs`
- Modify: `server/src/graphql.rs`, `server/src/http.rs`, `docs/audit/server-endpoints.md`

**Interfaces:**
- Consumes: Task 1's `DriveStore`.
- Produces:
  - `AppState.drive: DriveStore`.
  - `drive::ops::handle(store: &DriveStore, operation: &str, variables: &serde_json::Value) -> Option<Result<serde_json::Value, OpError>>`: `None` when the operation is not a Drive operation; `Ok` is the complete response body (`{"data":{…}}`); `OpError::BadVariables(String)` becomes HTTP 400, `OpError::Storage` HTTP 500 with a `drive_failed op=<name>` warn line (no content, no uids).
  - `drive::wire::object_json(&StoredObject) -> Value`, `metadata_json`, `permissions_json`, `user_facing_error(message: &str) -> Value`.
  - Operations answered here: `GetUpdatedCloudObjects`, `GetCloudObject`, `CreateNotebook`, `UpdateNotebook`, `CreateWorkflow`, `UpdateWorkflow`, `CreateFolder`, `UpdateFolder`, `CreateGenericStringObject`, `UpdateGenericStringObject`, `BulkCreateObjects`, `GetCloudEnvironmentsQuery` (empty list, ops §1.20), `GetWorkspacesMetadataForUser` (teamless answer, graphql-notes B5.2 and sync §3).

- [ ] **Step 1: Failing tests** in `server/tests/drive.rs`, each posting to `/graphql/v2?op=<Name>` on the router with an in-memory store. Request variables are copied from the notes' tables; expected bodies from ops §2.3, §3 and §5.3.
  - `first_poll_of_an_empty_store_matches_the_minimal_answer`: the body equals the "nothing to report" JSON of ops §5.3 exactly.
  - `created_notebook_comes_back_in_the_next_poll`, and the same for workflow, folder and generic string object; each asserts the revision appears where ops §3.1's table says the client reads it and that both places are equal.
  - `poll_omits_objects_whose_version_vector_matches`, `poll_returns_an_object_when_any_timestamp_differs`, `force_refresh_returns_everything`, `poll_returns_objects_the_client_did_not_list`.
  - `unknown_uids_without_a_tombstone_are_not_reported_deleted` (Review Focus 1); `tombstoned_uid_is_reported_in_the_list_it_was_sent_in` (insert the tombstone through the store).
  - `stale_revision_is_rejected_with_the_stored_object`: the answer's typename is the kind's `…UpdateRejected` and carries the stored content (Review Focus 2).
  - `update_of_a_missing_object_is_a_user_facing_error`.
  - `repeated_create_with_the_same_client_id_returns_the_first_object` (Review Focus 5); `bulk_create_echoes_every_client_id_exactly`.
  - `second_object_with_the_same_uniqueness_key_is_a_unique_key_conflict` (typename per ops §3.1); `bulk_create_with_one_conflict_creates_nothing`.
  - `create_in_a_missing_folder_is_a_user_facing_error`.
  - `get_cloud_object_returns_a_folder_as_folder_with_descendants` (ops §1.2); `get_cloud_object_of_a_missing_uid_is_a_user_facing_error`.
  - `drive_operations_need_the_token` (401 without it when a token is set).
  - `a_two_megabyte_notebook_is_accepted`; `content_is_never_logged` (capture the log at trace level during a create and an update; the notebook text does not appear).
- [ ] **Step 2: Run**; they fail.
- [ ] **Step 3: Implement** `wire.rs` from ops §2.2-§2.3 and `ops.rs` from ops §3 and §5. Poll rule: ops §5.4 rules 1, 2 and 4, with rule 3 replaced by the tombstone rule of Global Constraints. `graphql_handler` asks `drive::ops::handle` first and falls back to the canned answers. Raise the body limit of `/graphql/v2` to 16 MiB.
- [ ] **Step 4:** In `docs/audit/server-endpoints.md` correct the Drive poll description (one attempt plus three retries, then every 10-12 minutes; sync §2.7) and note that both operations are now answered.
- [ ] **Step 5: Run** all server tests and `scripts/in-container.sh scripts/e2e-openai.sh core` (the agent path must be unaffected; the server log now has no `unhandled … GetUpdatedCloudObjects`). **Commit.**

### Task 3: Proof in the real terminal (gate)

Nothing after this task starts until it passes. It is the spec's early experiment for Drive: create an object, restart the terminal, see it come back.

**Files:**
- Create: `scripts/e2e-drive.sh`, `scripts/ui-drive-create.sh`, `scripts/ui-drive-show.sh`
- Modify: `server/src/http.rs` (capture option), this plan (findings section), both research notes (UNKNOWN lists)

**Interfaces:**
- Produces:
  - `WARP_LOCAL_SERVER_CAPTURE_DIR`: when set, the server appends one JSON line per GraphQL request to `<dir>/graphql.jsonl` with `op`, `variables` and the response body. No headers. Startup logs a warning that request content is being written to disk. Unset in every package and unit file.
  - `scripts/e2e-drive.sh <phase>…` with phases `create` (fresh home, server with a fresh database kept under `$WARP_OUT/drive.sqlite`), `restart` (same database, fresh terminal home: proves the content came from the server), `relaunch` (same home and database). Exit 0 only if the phase's checks pass.

- [ ] **Step 1:** Add the capture option with a test (`capture_writes_op_variables_and_answer_but_no_headers`).
- [ ] **Step 2:** Write `ui-drive-create.sh`: open the Drive panel, create one workflow and one notebook with known names (`e2e-workflow`, `e2e-notebook`) and a known body, screenshot after each step. Find the keys and click positions from screenshots, as plan 2's UI scripts did.
- [ ] **Step 3:** `e2e-drive.sh create`: passes when the capture shows `CreateWorkflow` and `CreateNotebook` answered with their `…Output` typenames, the server's database holds both objects, and the terminal log has no `Failed to create` line. Look at the screenshots: both objects are listed in the panel without an error mark.
- [ ] **Step 4:** `e2e-drive.sh restart`: with a new terminal home, `ui-drive-show.sh` opens the panel and takes a screenshot; pass when the first poll's answer contained both objects and the screenshot lists both names.
- [ ] **Step 5:** Edit the notebook in the terminal, run `relaunch`, and check the edit is in the database and on screen; trash the workflow from the panel and note what the terminal sends (it is unanswered until Task 4; record the request).
- [ ] **Step 6: Record findings.** From the capture, answer and write into a "Findings from the first Drive run (Task 3)" section at the top of this plan, and mark them answered in the notes: the exact timestamp spelling the terminal sends (ops UNKNOWN 1); whether omitted nullable keys are accepted (2); which objects the terminal creates by itself after the first successful poll, and whether that opens the websocket at once (sync UNKNOWN 9); what `connection_init` and the first `subscribe` look like if the websocket is attempted (sync UNKNOWN 2, 11: capture the upgrade attempt's headers in the server log at debug level); how often edit access is grabbed (ops UNKNOWN 12). Anything that contradicts a later task's step is fixed in that step now.
- [ ] **Step 7:** `scripts/in-container.sh scripts/netcheck.sh` idle run still shows 0 hostnames and 0 off-machine connections. **Commit.**

### Task 4: Trash, move, delete, edit access, actions, sharing refusals

**Files:**
- Modify: `server/src/drive/{mod,ops,wire}.rs`, `server/tests/drive.rs`

**Interfaces:**
- Consumes: Tasks 1-2.
- Produces:
  - Store methods `move_to(uid, parent: Option<String>)`, `trash(uid)`, `untrash(uid)`, `delete(uid) -> Vec<(String, ObjectKind)>` (the object and every descendant, tombstoned), `empty_trash() -> Vec<(String, ObjectKind)>`, `set_editor(uid, held: bool)`, `record_action(uid, action_type, ts) -> ActionHistory`.
  - `Change` values returned by every mutating store method, for Task 6: `Change::Content(StoredObject)`, `Change::Metadata(StoredObject)`, `Change::Deleted(String)`, `Change::Action { uid, history }`. Task 2's creates and updates are changed to return them too.
  - Operations: `MoveObject`, `TrashObject`, `UntrashObject`, `DeleteObject`, `EmptyTrash`, `GrabNotebookEditAccess`, `GiveUpNotebookEditAccess`, `RecordObjectAction`; and `AddObjectGuests`, `UpdateObjectGuests`, `RemoveObjectGuest`, `SetObjectLinkPermissions`, `RemoveObjectLinkPermissions`, `LeaveObject`, `TransferNotebookOwner`, `TransferWorkflowOwner`, `TransferGenericStringObjectOwner` answered with the "not available" error in the shape each client method decodes (sync §9, last paragraph).

- [ ] **Step 1: Failing tests:**
  - `trash_sets_trashed_ts_and_bumps_only_the_metadata_timestamp`; `trashed_objects_are_still_returned_by_polls`; `untrash_clears_it_and_returns_the_metadata`.
  - `untrash_under_a_deleted_or_trashed_parent_moves_the_object_to_the_root` (my call for ops UNKNOWN 8, unless Task 3 showed otherwise).
  - `move_changes_parent_and_metadata_timestamp`; `moving_a_folder_into_its_own_descendant_is_a_user_facing_error`; `move_to_a_missing_folder_is_a_user_facing_error`.
  - `deleting_a_folder_lists_every_descendant` (Review Focus 4): three levels with mixed kinds; `deletedUids` has all of them, none is left in the store, each has a tombstone and is reported deleted by the next poll that lists it.
  - `empty_trash_deletes_trashed_objects_and_their_descendants_only`.
  - `delete_of_a_missing_uid_succeeds_with_that_uid` (a repeated delete must not strand the object in the terminal).
  - `grab_sets_the_current_editor_and_give_up_clears_it`, both bumping the metadata timestamp only.
  - `record_action_returns_a_history_with_a_processed_timestamp` (ops §0.7); `poll_returns_action_history_when_actions_ts_differs`.
  - `deleted_object_frees_its_uniqueness_key`; `trashed_object_keeps_it` (my call for ops UNKNOWN 6).
  - `null_permissions_ts_alone_does_not_return_an_object` (Task 3 finding 9): a listed object whose revision and metadata timestamps match and whose `permissionsTs` is null is not returned, because the server's permissions never change apart from the metadata timestamp; a null `revisionTs` or `metadataTs` still counts as "differs".
  - `sharing_operations_answer_not_available`: one case per operation listed above; each body decodes as that operation's error variant and the store is unchanged.
- [ ] **Step 2: Run**; fail. **Step 3: Implement** from ops §3.8 and §4. Deleting and emptying run in one transaction.
- [ ] **Step 4:** Extend `ui-drive-create.sh`/`e2e-drive.sh` with a `trash` phase: trash and restore the workflow, delete the notebook for good, relaunch; the capture shows the three operations answered and the panel shows the workflow only. The `relaunch` phase already trashes the workflow (`ui-drive-edit.sh`, Task 3 finding 8): once `TrashObject` is answered, make `relaunch` check that it was answered with `TrashObjectOutput` and that the workflow is in the database's trash, and check the panel positions `ui-drive-show.sh` clicks (the workflow then leaves the list). Also check `GrabNotebookEditAccess` is answered once per restored notebook and no longer retried (Task 3 finding 7).
- [ ] **Step 5: Run** all tests and `e2e-drive.sh create restart trash`. **Commit.**

### Task 5: Websocket endpoint

> Superseded by the follow-ups to the final review: the `connection_init` timeout is 3 s (not 10 s), sockets waiting for it have a separate pool of 8 (a full pool refuses the upgrade with 503), and only acknowledged connections count toward the 32, so the 33rd is closed with 1013 at acknowledgement instead of a 503 at the upgrade (tests `no_connection_init_within_3_seconds_closes_with_4408`, `at_most_32_acknowledged_connections`).

**Files:**
- Create: `server/src/drive/{hub,ws}.rs`, `server/tests/drive_ws.rs`, `tools/drivecheck/drivecheck.py`
- Modify: `server/Cargo.toml` (axum `ws`), `server/src/http.rs`, `server/src/main.rs`

**Interfaces:**
- Consumes: `Change` from Task 4.
- Produces:
  - `Hub::new()`, `Hub::publish(&self, change: Change)`, `Hub::subscribe(&self) -> tokio::sync::broadcast::Receiver<Change>` (capacity 1024); `AppState.hub: Hub`.
  - `drive::ws::message_json(subscription_id: &str, change: &Change) -> Value` (the `next` envelope of sync §4.5).
  - `GET /graphql/v2` with `Upgrade: websocket`.
  - `tools/drivecheck/drivecheck.py`: `poll`, `create-notebook <title> <text>`, `listen <seconds>` against a server address and token; standard library only for HTTP, a minimal websocket client for `listen`. Used by this task's manual check and by Task 6.

- [ ] **Step 1: Failing tests** in `drive_ws.rs`, with a real listener on a free loopback port and `tokio-tungstenite` as a dev-dependency:
  - `upgrade_answers_with_the_graphql_transport_ws_subprotocol`; `upgrade_without_that_subprotocol_is_refused_with_400`.
  - `upgrade_with_an_origin_header_is_refused_with_403`; `tokenless_server_refuses_a_non_loopback_host`.
  - `upgrade_needs_no_authorization_header` but `nothing_is_sent_before_connection_init`.
  - `valid_token_in_connection_init_gets_connection_ack` (key matched case-insensitively); `wrong_or_missing_token_closes_with_4403`; `tokenless_server_acks_an_empty_payload`; `no_connection_init_within_10_seconds_closes_with_4408` (tokio time paused). Use the frames Task 3 recorded (finding 6): `{"type":"connection_init","payload":{}}` from a terminal without a token, `{"payload":{"authorization":"Bearer <token>"}}` with one, then `subscribe` with id `"0"`, `variables: null`, `operationName: "GetWarpDriveUpdates"`.
  - `subscribe_then_publish_delivers_a_next_message_with_the_subscription_id` for each `Change` variant, bodies as in sync §4.5.
  - `a_reconnect_nudge_follows_each_subscribe`: after `subscribe` the server sends one `TeamMembershipsChanged` so the terminal re-polls (sync §4.9).
  - `server_pings_every_25_seconds_and_drops_a_silent_peer_after_two_missed_pongs`.
  - `protocol_ping_is_answered_with_pong`; `client_complete_ends_the_subscription_but_keeps_the_socket`.
  - `shutdown_sends_complete_then_close` (Review Focus 3): on the server's shutdown signal each subscription gets `complete`, then a Close frame with code 1000.
  - `a_slow_client_that_lags_the_hub_is_closed_with_complete`: it must re-poll rather than miss changes silently.
  - `at_most_32_connections`: the 33rd upgrade is refused with 503.
- [ ] **Step 2: Run**; fail. **Step 3: Implement.** The `authenticate` middleware lets the upgrade through without a bearer header but keeps its Origin, `Sec-Fetch-Site` and Host checks; the socket is unauthenticated until `connection_init`. Token comparison is the same constant-time compare as HTTP. Task 3's debug-level `upgrade_attempt` log line may stay or go, but it must keep logging header names only (values only for the non-secret headers). `main` handles SIGTERM and SIGINT with a graceful shutdown that runs the websocket shutdown first, bounded to 3 seconds.
- [ ] **Step 4:** Manual check with `drivecheck.py listen` against the release build: ack, nudge, and a clean close when the server is stopped. **Commit.**

### Task 6: Live updates between terminals

**Files:**
- Modify: `server/src/drive/ops.rs`, `server/src/http.rs`, `scripts/e2e-drive.sh`, `server/tests/drive_ws.rs`

**Interfaces:**
- Consumes: `Hub`, `Change`.
- Produces: every mutating operation publishes its changes after commit. `e2e-drive.sh live` phase.

- [ ] **Step 1: Failing tests:** for each mutating operation, a websocket client subscribed before the HTTP request receives the message sync §4.5's last table names for it (`create_is_pushed_as_object_content_updated`, …, `delete_pushes_one_object_deleted_per_descendant`, `rejected_update_pushes_nothing`, `sharing_refusal_pushes_nothing`, `metadata_changes_reach_the_terminal_that_made_them` (Task 4 finding 14: no echo suppression)). `push_is_not_sent_before_the_http_answer_is_ready`: the publish happens after the response body is built, on a task delayed by 200 ms (my call for sync UNKNOWN 12: a create's push must not reach the creating terminal before its own answer, or it may show a duplicate; Task 3 or this task's run may show the delay is unnecessary, in which case remove it and say so in the findings).
- [ ] **Step 2: Implement**; run; pass.
- [ ] **Step 3: Two-terminal run.** `e2e-drive.sh live`: one server, terminal A and terminal B on two virtual displays with separate homes. A creates a notebook. Pass when B's log has `Received ObjectContentUpdated message in CloudObjects::Listener` within 10 seconds and B's panel screenshot lists the notebook; then A trashes it and B logs `Received ObjectMetadataUpdated`. Neither terminal shows the object twice (check A's panel screenshot).
- [ ] **Step 4: Conflict run.** Two terminals cannot be made to race reliably, so the second writer is `drivecheck.py`: open the notebook in terminal A, type into it, and within the same second update the same notebook through `drivecheck` (add an `update-notebook <uid> <text>` command for this). Pass when A shows its conflict banner (screenshot) and the server holds the `drivecheck` text. Record what happened in the findings section either way.
- [ ] **Step 5: Restart run.** Stop and start the server while both terminals are open; within 60 seconds both logs show a new websocket connection and no `websocket connection failed` report. **Commit.**

### Task 7: Client patch 0010: no share dialog

**Files:**
- Modify (in `upstream/`, branch `local`): `app/src/drive/index.rs` (`DriveIndex::toggle_share_dialog`), `app/src/workspace/view.rs` (`check_and_trigger_drive_sharing_onboarding_block`)
- Create: `patches/0010-*.patch` via `scripts/export-patches.sh`

- [ ] **Step 1:** In both functions return early when `!crate::features::has_warp_accounts()` (sync §9, "Not hidden today"). If either has a unit test module with a reachable seam, add `share_dialog_stays_closed_without_accounts`; otherwise the check is step 3.
- [ ] **Step 2:** `scripts/in-container.sh scripts/build-warp.sh skip_login` finishes.
- [ ] **Step 3:** `e2e-drive.sh create`: after the first object is created no "Share" onboarding block appears (screenshot), and the capture has none of the sharing operations.
- [ ] **Step 4:** Commit in `upstream/`, export, commit the patch.

### Task 8: Package, service and guide

**Files:**
- Modify: `packaging/warp-local-server/warp-local-server.service`, `packaging/warp-local-server/PKGBUILD`, `server/config.example.toml`, `docs/server.md`, `docs/superpowers/specs/2026-12-13-warp-local-design.md` (database location, tombstone rule)

- [ ] **Step 1:** Unit: add `StateDirectory=warp-local-server` and `StateDirectoryMode=0700`, replace the "writes no files" comment, set `TimeoutStopSec=10`. `systemd-analyze verify` passes. The unit and package do not set `WARP_LOCAL_SERVER_CAPTURE_DIR` (Task 3); the guide may mention it as a debugging aid that writes Drive content to disk.
- [ ] **Step 2:** Guide, new section "Warp Drive": where the database is and how to move it; backup (`sqlite3 <file> ".backup <copy>"` while running, or copy the file and its `-wal` while stopped); what several terminals share and that changes appear live; that all terminals are the same user, so two people on one server see and can overwrite each other's Drive; what a terminal keeps when pointed at a different server (its cached objects stay local and are not uploaded); that sharing and teams are not available; that Drive content travels unencrypted on a LAN unless the owner adds TLS or a tunnel. Add Drive to the first-real-run checklist: create a workflow, restart the terminal, see it again.
- [ ] **Step 3:** Bump the server package to 0.2.0, build both packages, install them in the container, run `e2e-drive.sh create restart trash live` and `e2e-openai.sh core picker` with `WARP_BIN=/usr/bin/warp-local` and `WARP_SERVER_BIN=/usr/bin/warp-local-server`, and the idle netcheck. All pass; namcap shows no new errors.
- [ ] **Step 4: Commit.**

## Not in this plan

- Welcome objects: the server seeds none (sync §1.5).
- Automatic purge of old trash, and pruning of tombstones.
- Any use of Drive content by the agent (rules and profiles reaching the prompt, MCP servers): plan 4.
- Encrypting the database at rest.
