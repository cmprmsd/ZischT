# Drive sync lifecycle and the live-update subscription

Scope: how the unmodified terminal loads, polls, pushes and live-updates Warp Drive objects,
so that the companion server (`server/`) can implement the Drive store. Individual object
mutations (create/update/trash/...) are covered by the sibling notes; here they appear only
where the sync machinery depends on their answers.

Source tree: `/home/user/Tmp/warp-local/upstream`, HEAD `3aed4eb` (patch 0008) **plus
uncommitted edits in 12 files** (`git status --short`; of the files quoted below only
`app/src/workspaces/user_workspaces/mod.rs`, `app/src/features.rs` and
`crates/warp_features/src/lib.rs` are among them). All paths are relative to `upstream/`
unless they start with `server/`, `docs/`, `build/`.
Build: features `release_bundle,gui,nld_classifier_v2,skip_login`.

Markers: **RECONSTRUCTED** = derived from the cynic structs + schema, not seen on the wire.
**WIRE** = seen in a capture. **BINARY** = string found in the release binary
(`packaging/warp-local/src/target/release/warp-oss`) with `strings`. **MEMORY** = behaviour of
a third-party crate whose source is not on disk, recalled from memory, to be confirmed by
experiment. **INFERRED** = what the real Warp server must do, deduced from the client only.
**UNKNOWN** = not established; listed again in section 10.

---

## 0. Headline findings (read first)

1. **The Drive poll interval is 10-12 minutes, not 30 s.** `PERIODIC_POLL` is 600 s
   (`app/src/server/retry_strategies.rs:19`) with +0..20 % jitter
   (`app/src/server/cloud_objects/update_manager.rs:713-719`). The "4 requests in 120 s" in
   `docs/audit/server-endpoints.md` are one attempt plus three retries: the capture has them
   at t, t+2.4 s, t+6.7 s, t+15.6 s (`build/pkg-stub/requests.jsonl`, 12:36:43.83, :46.23,
   :50.51, :59.41), matching `PERIODIC_POLL_RETRY_STRATEGY` = 2 s x2, 3 retries, +0..20 %
   (`retry_strategies.rs:23-28`). After the fourth failure nothing is sent for ~10 min.
   Without the websocket, a second terminal therefore sees a change up to 12 minutes late.
2. **While `GetUpdatedCloudObjects` fails, nothing is ever uploaded.** The sync queue starts
   with `should_dequeue: false` (`app/src/server/sync_queue.rs:375`) and is only started
   after a *successful* fetch (`update_manager.rs:1061-1062`). The current 404 therefore
   freezes all Drive writes, settings sync and everything waiting on
   `UpdateManager::initial_load_complete()` (list in 1.4).
3. **The websocket handshake carries no `Authorization` header.** The token is sent only
   inside the `connection_init` payload (`app/src/server/server_api/object.rs:661-669`).
   `server/src/http.rs:117-126` rejects every request without the header with 401, so the
   upgrade route must be exempt from the header check and authenticate from the payload.
4. **The server must answer the upgrade with `Sec-WebSocket-Protocol: graphql-transport-ws`.**
   tungstenite 0.24 fails the handshake otherwise (BINARY: "Server sent no subprotocol").
5. **The client gives up on the websocket for good after 6 consecutive failures** (about
   2.5-3.5 minutes): `LISTENER_RETRY_STRATEGY` is 5 retries, 25-40 s apart
   (`retry_strategies.rs:41-45`), and the final failure only logs
   (`app/src/server/cloud_objects/listener.rs:369-371`). It is retried again only on
   network Offline->Online, CPU wake, or restart (`listener.rs:173-232`). A server that is
   down for five minutes loses live updates on every running terminal until one of those.
6. **Object uids must be exactly 22 characters** (`crates/cloud_objects/src/ids.rs:160,
   246-256`). Other lengths are padded/truncated in release builds (`ids.rs:209-230`) and
   panic in debug builds. They must not contain `-` (`ids.rs:197-203` splits on it).
7. **Timestamps must have at most microsecond precision.** The local cache stores
   `revision_ts`/`metadata_last_updated_ts` as microseconds
   (`crates/cloud_object_persistence/src/objects.rs:163,196,458,465`). A nanosecond
   `revisionTs` would no longer equal the server's after a restart of the terminal: every
   poll would re-send the object and every update would be rejected as stale.
8. **Two terminals of the same person are the same "user" to the edit lock.** The lock is
   keyed by user uid (`app/src/cloud_object/model/view.rs:97-109`) and every login-free
   terminal has uid `test_user_uid` (`crates/warp_server_auth/src/user.rs:175,194-207`). Both
   terminals consider themselves the current editor; the lock never protects one terminal
   from the other. Concurrent edits surface as revision conflicts instead (section 6, 8).
9. **A new operation appears as soon as the poll succeeds:** `GetCloudEnvironmentsQuery` is
   sent after every successful `GetUpdatedCloudObjects` (`update_manager.rs:1075-1078,
   1121-1140`). Failure only logs a warning.
10. **The websocket ignores loopback when a proxy variable is set.** With `HTTP_PROXY` /
    `HTTPS_PROXY` / `ALL_PROXY` in the environment the upgrade is tunnelled through the
    proxy unless `NO_PROXY` names the host (`crates/websocket/src/native.rs:27-54`,
    `crates/websocket/src/proxy.rs:42-56,158-175`); there is no built-in loopback bypass.
11. **The full share dialog is still reachable** in the login-free build through a one-time
    onboarding block and a deep link (section 9); from it the terminal sends
    `AddObjectGuests`, `SetObjectLinkPermissions` and friends to the user's server.

---

## 1. Start-up sequence (login-free build, server configured)

### 1.1 Order of events

| # | What happens | Where |
|---|---|---|
| 1 | SQLite cache `warp.sqlite` is read: all cloud objects, object actions, time of next forced refresh | `app/src/persistence/sqlite.rs:121`, `app/src/lib.rs:1838-1861` |
| 2 | Queue items are built from cached objects whose content is still pending (one create or one update per object) and from pending object actions | `app/src/lib.rs:2358-2390`, `app/src/server/sync_queue.rs:222-264` |
| 3 | `CloudModel` (in-memory objects), `SyncQueue` (not dequeuing yet), `ObjectActions`, `TeamUpdateManager`, `UpdateManager`, `CloudViewModel`, `Listener` are created in this order | `app/src/lib.rs:2368-2398, 2478, 2487, 2495, 2549, 2568` |
| 4 | `Listener::new` checks once whether the cache already holds a non-welcome object; if so it opens the websocket immediately (before any HTTP request) | `listener.rs:115-120` |
| 5 | Startup authentication with `Credentials::Test` calls `start_local_session`; it returns early if no server is configured | `app/src/auth/auth_manager.rs:327-357` |
| 6 | `TeamTesterStatus::initiate_data_pollers(false)` emits `InitiateDataPollers { force_refresh: false }` | `auth_manager.rs:341-343`, `app/src/workspaces/team_tester.rs:20-22` |
| 7 | `UpdateManager` starts polling: first `GetUpdatedCloudObjects` goes out now (needs `NetworkStatus::is_online()` and `is_logged_in()`) | `update_manager.rs:298-310, 617-624, 670-731` |
| 8 | `TeamUpdateManager` starts its poll: first `GetWorkspacesMetadataForUser` | `app/src/workspaces/update_manager.rs:108-119` (see graphql-notes B5.2) |
| 9 | `CloudPreferencesSyncer::handle_user_fetched` schedules settings sync; it waits for step 10 | `auth_manager.rs:344-346`, `app/src/settings/cloud_preferences_syncer.rs:436-510` |
| 10 | On the first successful `GetUpdatedCloudObjects`: objects applied to memory and SQLite, `SyncQueue::start_dequeueing`, `has_initial_load` set, `CloudModelEvent::InitialLoadCompleted` emitted once, `GetCloudEnvironmentsQuery` sent | `update_manager.rs:774-1091` |
| 11 | Queue drains: pending creates/updates are sent one object at a time (section 7) | `sync_queue.rs:704-760` |
| 12 | Next poll 600-720 s after the previous poll *finished* (success or exhausted retries) | `update_manager.rs:705-726` |

There is **no separate "initial load" operation**. The first poll and every later poll are the
same `GetUpdatedCloudObjects` request (`ObjectClient::fetch_changed_objects`,
`object.rs:703-919`; the result type is merely named `InitialLoadResponse`). The only other
read is `GetCloudObject` for a single uid (`object.rs:921-963`), used when a permissions
message names an unknown object (`update_manager.rs:1608-1618`) and by "revert to server".

### 1.2 First request of a fresh profile (WIRE)

`build/pkg-stub/requests.jsonl`: `POST /graphql/v2?op=GetUpdatedCloudObjects`,
`Authorization: Bearer t`, `Content-Type: application/json`, body 9026 bytes. The
reconstructed query text (2.2) plus
`"input":{"folders":[],"forceRefresh":true,"genericStringObjects":[],"notebooks":[],"workflows":[]}`
gives exactly 9026 bytes with the 220-byte residual of graphql-notes section 0 (9027 with
`false`), so on a fresh profile **`forceRefresh` is `true`** and all four lists are sent as
empty arrays, not null. `forceRefresh` is true whenever no "next forced refresh" time is
stored or it has passed (`app/src/cloud_object/model/persistence.rs:1801-1807`); after a
successful forced refresh the next one is scheduled 24-36 h later
(`persistence.rs:36-40, 1810-1820`, stored in table `cloud_objects_refreshes`,
`crates/persistence/src/schema.rs:110`).

### 1.3 Local SQLite cache

File `warp.sqlite` in the profile's data directory (`app/src/persistence/sqlite.rs:121,
448-464`). Tables that matter for Drive (`crates/persistence/src/schema.rs`):

| Table | Line | Content |
|---|---|---|
| `object_metadata` | 258-276 | one row per object: `is_pending`, `object_type`, `revision_ts` (micros), `server_id`, `client_id`, `retry_count`, `metadata_last_updated_ts` (micros), `trashed_ts`, `folder_id`, `is_welcome_object`, `creator_uid`, `last_editor_uid`, `current_editor` |
| `object_permissions` | 279 | owner, guests, link sharing, permissions timestamp |
| `notebooks`, `workflows`, `folders`, `generic_string_objects` | 234, 471, 176, 185 | content per type |
| `object_actions` | 243 | run history (pending and synced) |
| `user_profiles` | 426 | uid -> display name/email/photo |
| `cloud_objects_refreshes` | 110 | time of next forced refresh |
| `teams`, `team_members`, `team_settings`, `workspaces`, `workspace_teams` | 381-505 | workspace metadata cache |

Row keys are `"{Notebook|Workflow|Folder|GenericStringObject}-{uid}"` for synced objects and
`"Client-{uuid}"` for unsynced ones (`crates/cloud_objects/src/cloud_object/mod.rs:52-59`,
`crates/cloud_objects/src/ids.rs:19-29, 241-243`). The cache is authoritative at start: Drive
renders from it before any request, and the websocket decision in step 4 uses it.

### 1.4 What waits for the first successful poll

`has_initial_load` is set only in `on_changed_objects_fetched` (`update_manager.rs:1064`).
Waiting on it: settings sync (`cloud_preferences_syncer.rs:502`), privacy settings
(`app/src/settings/privacy.rs:718`), execution-profile reconciliation
(`app/src/ai/execution_profiles/profiles.rs:593, 674, 2182-2184`), auto-open of Drive for new
users (`app/src/workspace/view.rs:4471`), several root-view flows
(`app/src/root_view.rs:1061, 1125, 1146, 3491`), docker sandbox
(`app/src/terminal/view/docker_sandbox/mod.rs:258`). With the current 404 none of these ever
run.

### 1.5 Server has zero objects

- The client **never creates welcome objects**. `is_welcome_object` is only ever read from
  server metadata (`crates/cloud_objects/src/cloud_object/mod.rs:921-943`); no non-test code
  sets it to `true` (grep over `app/src`, `crates`). Welcome objects are server-made
  (INFERRED: the real server seeds them on sign-up).
- With an empty answer Drive is simply empty; `InitialLoadCompleted` still fires and the
  queue starts. Nothing is uploaded unless something local is pending.
- If the server chooses to seed welcome objects, a folder with `isWelcomeObject: true` is
  auto-expanded once (`persistence.rs:1736-1749`) and welcome objects do not count for the
  websocket condition (section 5) or for "has own objects" checks
  (`app/src/workspace/view.rs:4475-4487`, `persistence.rs:1600-1614`). Recommendation:
  seed nothing.
- ANSWERED by Task 3: right after the first successful load of an empty store the terminal
  creates four `JsonPreference` objects through the privacy settings sync
  (`app/src/settings/privacy.rs`; log "Warp Drive privacy preferences are not set, syncing
  local PrivacySettings values ..."), in two `BulkCreateObjects`: `TelemetryEnabled`,
  `CrashReportingEnabled`, `CloudConversationStorageEnabled`, then `CustomSecretRegexList`.
  So the websocket opens within a second of the first poll on every fresh profile. No
  execution profile or MCP object is created, and settings sync stays off as the source
  predicted (`app/src/settings/cloud_preferences.rs:12-14`; the local user counts as
  onboarded, `user.rs:181`, so it is not switched on at `cloud_preferences_syncer.rs:458-462`;
  log "Waiting to sync legacy cloud preference ... until it is explicitly set"). Earlier text
  here called this UNKNOWN and had missed the privacy settings path.

---

## 2. `GetUpdatedCloudObjects`

Definition: `crates/graphql/src/api/queries/get_updated_cloud_objects.rs`. Sender:
`object.rs:703-725`. HTTP: `POST {root}/graphql/v2?op=GetUpdatedCloudObjects`, body keys
`query`, `variables`, `operationName` (graphql-notes C.3).

### 2.1 Variables

There is no "since" timestamp. The client sends **the version tuple of every synced object it
holds** and the server answers with whatever differs (INFERRED).

```json
{
  "input": {
    "folders":              [ UpdatedObjectInput, ... ],
    "forceRefresh":         false,
    "genericStringObjects": [ UpdatedObjectInput, ... ],
    "notebooks":            [ UpdatedObjectInput, ... ],
    "workflows":            [ UpdatedObjectInput, ... ]
  },
  "requestContext": { ... }
}
```

Key order is the struct order (`get_updated_cloud_objects.rs:66-73`); the four lists are
always arrays, never null (`object.rs:714-720`). `UpdatedObjectInput`
(`get_updated_cloud_objects.rs:75-82`), built by `versions()`
(`app/src/cloud_object/mod.rs:749-765`):

| Field | Type | Value |
|---|---|---|
| `actionsTs` | Time or null | latest `processedAtTimestamp` the client has for this object's action history; null if none |
| `metadataTs` | Time or null | `metadata_last_updated_ts` |
| `permissionsTs` | Time or null | permissions `lastUpdatedTs` |
| `revisionTs` | Time (required) | content revision |
| `uid` | ID | 22-character server uid |

Only objects with a server id **and** a revision are listed (`mod.rs:750-751`); unsynced
(client-id) objects are not mentioned. Trashed objects are listed like any other.
`Time` is an RFC 3339 string (`crates/graphql/src/scalars/time.rs:5-6`).

`forceRefresh: true` (INFERRED): return every object the user can see, whatever the listed
versions. Client side it additionally (a) accepts metadata with an *equal* timestamp
(`persistence.rs:603-605`), (b) clears and refills the user-profile cache
(`update_manager.rs:1013-1018`), (c) schedules the next forced refresh
(`update_manager.rs:1050-1057`).

### 2.2 Query text (byte-length verified against the capture; see 1.2)

Full text: `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/drive-sync/out/GetUpdatedCloudObjects.graphql`
(8291 bytes; generator `/tmp/claude-1000/-home-user-Tmp-warp-local/8503c786-9256-483a-b583-324ae920180d/scratchpad/drive-sync/gen_drive_sync.py`;
the scratchpad is not durable, the structure below is sufficient to regenerate it).
Structure, with the repeated fragments named once:

```graphql
query GetUpdatedCloudObjects($input: UpdatedCloudObjectsInput!, $requestContext: RequestContext!) {
  updatedCloudObjects(input: $input, requestContext: $requestContext) {
    __typename
    ... on UpdatedCloudObjectsOutput {
      actionHistories { <HISTORY> }
      deletedObjectUids { folderUids genericStringObjectUids notebookUids workflowUids }
      folders { name <METADATA> <PERMISSIONS> isWarpPack }
      genericStringObjects { format <METADATA> <PERMISSIONS> serializedModel }
      mcpGallery { description galleryItemId instructionsInMarkdown
                   jsonTemplate { json variables { key allowedValues } } template title version }
      notebooks { data title aiDocumentId <METADATA> <PERMISSIONS> }
      responseContext { serverVersion }
      userProfiles { displayName email photoUrl uid }
      workflows { data <METADATA> <PERMISSIONS> }
    }
    ... on UserFacingError { <as in graphql-notes A.1> }
  }
}

<METADATA> =
  metadata { creatorUid currentEditorUid isWelcomeObject lastEditorUid metadataLastUpdatedTs
             parent { __typename ... on FolderContainer { folderUid } ... on Space { uid type } }
             revisionTs trashedTs uid }
<PERMISSIONS> =
  permissions { guests { accessLevel
                         source { __typename ... on FolderContainer { folderUid } ... on Space { uid type } }
                         subject { __typename ... on UserGuest { firebaseUid }
                                   ... on PendingUserGuest { email } ... on TeamGuest { uid } } }
                lastUpdatedTs
                anyoneLinkSharing { accessLevel source { <as above> } }
                space { uid type } }
<HISTORY> =
  actions { __typename
            ... on BundledActions { actionType count latestProcessedAtTimestamp latestTimestamp oldestTimestamp }
            ... on SingleAction { actionType processedAtTimestamp timestamp } }
  latestProcessedAtTimestamp latestTimestamp objectType uid
```

Structs: `Folder` `crates/graphql/src/api/folder.rs:6-13`; `Notebook` `notebook.rs:8-15`;
`Workflow` `workflow.rs:6-11`; `GenericStringObject` `generic_string_object.rs:6-12`;
`ObjectMetadata`, `Container`, `Space` `object.rs:10-21, 91-117`; `ObjectPermissions` and
guests `object_permissions.rs:8-86`; `ObjectActionHistory` `object_actions.rs:11-42`;
`MCPGalleryTemplate` `mcp_gallery_template.rs:3-27`; `PublicUserProfile` `user.rs:3-9`.

### 2.3 Field rules a response must obey

Every selected key must be present (explicit `null` for nullable ones; graphql-notes C.5).

| Field | Rule | Source |
|---|---|---|
| `__typename` (result) | `UpdatedCloudObjectsOutput`; `UserFacingError` -> request fails with its message; anything else -> "unknown variant" error | `object.rs:727-728, 912-917` |
| `deletedObjectUids` | object required; its four members nullable | schema.graphql:1295-1300, 4858 |
| `responseContext` | object required; `serverVersion` nullable | schema.graphql:4863 |
| `folders`, `notebooks`, `workflows`, `genericStringObjects`, `actionHistories`, `userProfiles`, `mcpGallery` | null or array | schema.graphql:4857-4865 |
| `metadata.uid` | exactly 22 chars, no `-` | `ids.rs:160, 197-203, 246-256` |
| `metadata.parent.__typename` | `Space` (top level; `uid`,`type` must be present and valid but are otherwise ignored) or `FolderContainer` (`folderUid` 22 chars). Unknown typename = top level | `cloud_object/mod.rs:924-929` |
| `metadata.revisionTs`, `metadataLastUpdatedTs` | required, RFC 3339, microsecond precision at most | 0.7 |
| `metadata.trashedTs` | null = not trashed | `mod.rs:934` |
| `metadata.isWelcomeObject` | bool; use `false` | 1.5 |
| `metadata.creatorUid`, `lastEditorUid`, `currentEditorUid` | string or null; the local user is `test_user_uid` | `user.rs:175` |
| `permissions.space` | `{"uid": <owner uid>, "type": "User"}`. `type` is `User` or `Team` (no fallback: any other string fails the whole response). With `SharedWithMe` off (it is: `crates/warp_features/src/lib.rs:1150`) every `User` space is the personal drive regardless of `uid` | `object.rs:101-106`, `user_workspaces/mod.rs:739-752` |
| `permissions.guests` | array, use `[]`. A guest with unknown `subject.__typename` drops the whole object | `mod.rs:946-1008` |
| `permissions.anyoneLinkSharing` | null | |
| `permissions.lastUpdatedTs` | required Time | `object_permissions.rs:10` |
| `accessLevel` | `Editor` / `Full` / `Viewer` (no fallback) | `object_permissions.rs:72-80` |
| `notebooks[].aiDocumentId` | null, or a string `AIDocumentId::try_from` accepts; otherwise the notebook is silently dropped | `server_cloud_object.rs:187-190`, `object.rs:734` |
| `workflows[].data` | the JSON string the client sent on create/update, verbatim. If it does not parse as a workflow the object is silently dropped | `server_cloud_object.rs:210`, `object.rs:744` |
| `genericStringObjects[].format` | `JsonEnvVarCollection`, `JsonPreference`, `JsonWorkflowEnum`, `JsonAIFact`, `JsonMCPServer`, `JsonAIExecutionProfile`, `JsonTemplatableMCPServer`, `JsonCloudEnvironment`, `JsonScheduledAmbientAgent`; anything else is skipped | `generic_string_object.rs:14-40`, `object.rs:762-831` |
| `genericStringObjects[].serializedModel` | verbatim string from create/update; parse failure drops the object and reports an error | `object.rs:1389-1410` |
| `folders[].isWarpPack` | bool, `false` | `folder.rs:11-12` |
| `actionHistories[].objectType` | `Notebook`/`Workflow`/`Folder`/`GenericStringObject`; `AIConversation` or unknown drops that history | `object.rs:14-28`, `cloud_object/mod.rs:232-248` |
| `actionHistories[].latestProcessedAtTimestamp` | must be non-null or the history is dropped | `app/src/server/graphql/schema/util.rs:83-88` |
| `actionType` | `EXECUTED` (only value; no fallback) | schema.graphql:216-218, `object_actions.rs:6-9` |

A dropped object is not an error: the rest of the response is applied. A serde failure
(missing key, bad enum, wrong type) loses the whole response and counts as a failed poll.

### 2.4 Minimal valid responses

(a) Nothing changed:

```json
{"data":{"updatedCloudObjects":{
  "__typename":"UpdatedCloudObjectsOutput",
  "actionHistories":null,
  "deletedObjectUids":{"folderUids":null,"genericStringObjectUids":null,"notebookUids":null,"workflowUids":null},
  "folders":null,
  "genericStringObjects":null,
  "mcpGallery":null,
  "notebooks":null,
  "responseContext":{"serverVersion":null},
  "userProfiles":null,
  "workflows":null}}}
```

Empty arrays instead of null are equally valid.

(b) One notebook, one workflow, one folder, one generic string object changed; one notebook
deleted. `M(...)` and `P` abbreviate the objects shown underneath; in the real body they are
written out in full for every object (this block is therefore not literal JSON).

```text
{"data":{"updatedCloudObjects":{
  "__typename":"UpdatedCloudObjectsOutput",
  "actionHistories":null,
  "deletedObjectUids":{"folderUids":null,"genericStringObjectUids":null,
                       "notebookUids":["nb00000000000000000009"],"workflowUids":null},
  "folders":[{"name":"Scripts","metadata":M("fd00000000000000000001", parent=space),"permissions":P,"isWarpPack":false}],
  "genericStringObjects":[{"format":"JsonEnvVarCollection",
                           "metadata":M("gs00000000000000000001", parent=space),"permissions":P,
                           "serializedModel":"<string stored from CreateGenericStringObject/UpdateGenericStringObject>"}],
  "mcpGallery":null,
  "notebooks":[{"data":"# Runbook\n\nsteps\n","title":"Runbook","aiDocumentId":null,
                "metadata":M("nb00000000000000000001", parent=folder fd00000000000000000001),"permissions":P}],
  "responseContext":{"serverVersion":null},
  "userProfiles":[{"displayName":"alice","email":"alice@localhost","photoUrl":null,"uid":"test_user_uid"}],
  "workflows":[{"data":"<JSON string stored from CreateWorkflow/UpdateWorkflow>",
                "metadata":M("wf00000000000000000001", parent=space),"permissions":P}]}}}
```

```text
M(uid, parent=space) =
{"creatorUid":"test_user_uid","currentEditorUid":null,"isWelcomeObject":false,
 "lastEditorUid":"test_user_uid","metadataLastUpdatedTs":"2026-12-20T10:00:00.123456Z",
 "parent":{"__typename":"Space","uid":"test_user_uid","type":"User"},
 "revisionTs":"2026-12-20T10:00:00.123456Z","trashedTs":null,"uid":"<uid>"}

M(uid, parent=folder F) = same, with
 "parent":{"__typename":"FolderContainer","folderUid":"<F>"}

P =
{"guests":[],"lastUpdatedTs":"2026-12-20T09:00:00.000000Z","anyoneLinkSharing":null,
 "space":{"uid":"test_user_uid","type":"User"}}
```

`userProfiles` may be null; the profile cache is only consulted for editors other than the
current user (`view.rs:111-114`).

### 2.5 What the client does with the response

`update_manager.rs:774-1091`, in order:

1. `deletedObjectUids.*`: each uid is removed from memory with its action history
   (`:797-801, 1182-1219`) and from SQLite (`:843-845`). A uid the client does not have is a
   no-op (`persistence.rs:1078`).
2. `notebooks`, `workflows`, `folders`, each GSO format: `update_objects_from_initial_load`
   (`persistence.rs:1700-1730`) per object:
   - content: **no revision comparison**. If the local object has pending content changes or
     an open conflict, the server copy is stored as the *conflicting* version; otherwise it
     overwrites content and revision
     (`crates/cloud_objects/src/cloud_object/generic_cloud_object.rs:151-165`). Unknown uid ->
     new object.
   - metadata (`currentEditorUid`, `trashedTs`, parent folder, `creatorUid`,
     `metadataLastUpdatedTs`): applied only if the incoming `metadataLastUpdatedTs` is
     **strictly newer** (or equal under `forceRefresh`) (`persistence.rs:591-664`,
     `cloud_object/mod.rs:668-677`).
   - permissions: overwritten unconditionally (`persistence.rs:731-748`).
   - a folder keeps its local open/closed state (`update_manager.rs:786-795`).
3. `userProfiles` upserted (`:1020-1027`).
4. `actionHistories`: each replaces the local history if the client has none or the server's
   `latestProcessedAtTimestamp` is >= the client's (`:1031-1035, 4010-4030`).
5. SQLite written; **sync queue started** (`:1059-1062`); first-load flag set (`:1064-1073`).
6. `GetCloudEnvironmentsQuery` sent (`:1078`). Minimal answer (struct at
   `crates/graphql/src/api/queries/get_cloud_environments.rs:12-27`):
   `{"data":{"getCloudEnvironments":{"__typename":"GetCloudEnvironmentsOutput","cloudEnvironments":[],"responseContext":{"serverVersion":null}}}}`
7. Non-empty `mcpGallery` -> gallery event (`:1080-1084`); changed preference objects ->
   settings applied (`:1086-1090`).

Consequence for the server: **return an object only when one of its three timestamps
differs from what the client listed** (or the client did not list it, or `forceRefresh`).
Returning an unchanged object while the terminal has an unsent edit puts that object into
conflict state.

### 2.6 Deletion and trash

| Case | How it reaches a polling client |
|---|---|
| Object permanently deleted (`DeleteObject`, `EmptyTrash`) | the client lists the uid; the server answers with the uid in `deletedObjectUids.<type>Uids` (INFERRED: any listed uid the server does not have, or the user may no longer see). The type bucket only decides the SQLite key prefix (`update_manager.rs:803-821`) |
| Object trashed | not a deletion. The object stays; `metadata.trashedTs` becomes non-null and `metadataLastUpdatedTs` advances. Client emits `ObjectTrashed` (`persistence.rs:643-647`) |
| Object restored | `trashedTs` back to null with a newer `metadataLastUpdatedTs` -> `ObjectUntrashed` (`persistence.rs:648-651`) |
| Object moved | `metadata.parent` changes with a newer `metadataLastUpdatedTs` -> `ObjectMoved` (`persistence.rs:634-641`) |

Because the client never lists unsynced objects, the server needs no tombstones: "listed but
absent" is sufficient.

### 2.7 Polling, triggers and backoff

| Trigger | Retry strategy | Source |
|---|---|---|
| Periodic: at start, then 600-720 s after the previous cycle ended | 3 retries after 2-2.4 s, 4-4.8 s, 8-9.6 s; then wait for the next cycle | `update_manager.rs:670-731`, `retry_strategies.rs:19-28` |
| Websocket reconnected after >= 60 s down: once, after a random 0-30 s delay | 3 retries after 100-150 ms, 500-750 ms, 2.5-3.75 s | `listener.rs:32-37, 280-298`, `update_manager.rs:627-653`, `retry_strategies.rs:33-38` |
| Subscription message `TeamMembershipsChanged` | same out-of-band strategy | `update_manager.rs:1093-1099` |
| `InitiateDataPollers { force_refresh: true }` (team join link; not reachable here) | out-of-band | `update_manager.rs:304-307` |
| Network Offline -> Online | restarts the periodic poll immediately | `update_manager.rs:733-749` |

Every error is retried alike (HTTP status, transport, deserialisation, `UserFacingError`);
jitter is additive only (`crates/warpui_core/src/core/mod.rs:578-582`). Out-of-band
refreshes always send `forceRefresh: false` (`update_manager.rs:639`). While Offline the
poll and the queue are stopped (`:743-746`). Logging: `fetch_changed_objects: request failed
with error ... Trying again.` / `... Retries exhausted.` at WARN (`:761-770`).

---

## 3. `GetWorkspacesMetadataForUser` and Drive

Shape, triggers and the neutral answer are in graphql-notes B5.2. For Drive specifically:

| Question | Answer | Source |
|---|---|---|
| Does Drive read anything from it for a teamless user? | Only "is the user in a team" (`has_teams`) and the list of team spaces. With `workspaces: []` there is one space, the personal drive | `user_workspaces/mod.rs:695-725, 765`, `listener.rs:132-148` |
| Personal drive owner | `Owner::User { user_uid }` from the local auth state, **not** from this response. `profile.uid` in the answer is not used for ownership | `user_workspaces/mod.rs:720-725` |
| Object limits ("shared objects creation limit") | Evaluated per team only; with no team every check returns "allowed" | `user_workspaces/mod.rs:507-600` |
| Personal object limits / over quota | Only for feature-gated anonymous users with `personal_object_limits`; the local user has `anonymous_user_type: None` and `personal_object_limits: None`, so never | `app/src/drive/drive_helpers.rs:26-37`, `crates/warp_server_auth/src/user.rs:183-186` |
| Tier policies (`sharedNotebooksPolicy`, `sharedWorkflowsPolicy`), delinquency | Read from `team.billing_metadata`; unreachable without a team | `user_workspaces/mod.rs:544-563, 581-600` |
| Does the current 404 break Drive? | No. Workspaces stay empty, which is the teamless state. Cost: 4 requests per 10 minutes and info-level log lines | graphql-notes B5.2 |
| Effect of a successful empty answer on the websocket | `TeamsChanged` fires, `has_teams()` is false, the listener is not started by it | `listener.rs:137-148` |
| Server-side limit errors | If the server ever answers a create with `UserFacingError` the object is marked errored and a toast shows the message (section 7). The server should never do that for limits | `sync_queue.rs:1352-1364` |

Recommendation: answer with the B5.2 neutral body (`workspaces: []`). Never return a
workspace with a team: a team makes the websocket open unconditionally and exposes team
spaces, limits, "Move to team", billing banners and sharing UI (section 9).

---

## 4. The websocket subscription `warpDriveUpdates`

### 4.1 Library stack

| Layer | Crate | Evidence |
|---|---|---|
| GraphQL-over-websocket client | `graphql-ws-client` 0.11.1, features `client-cynic`, `tungstenite`; the `next` API (`Client::build(conn).payload(..)?.subscribe(op)`) | `Cargo.toml:174`, `crates/graphql/Cargo.toml:29-30`, `Cargo.lock:6104-6105`, `crates/websocket/src/native.rs:66-68`, BINARY: `graphql-ws-client-0.11.1/src/next/production_future.rs`, `.../next/keepalive.rs` |
| Websocket | `async-tungstenite` 0.28.2 (tokio + rustls, platform verifier) over `tungstenite` 0.24.0 | `Cargo.lock:1510-1511, 14770-14771`, `crates/websocket/src/native.rs:5-25` |
| Glue | `start_graphql_streaming_operation` | `crates/graphql/src/api/subscriptions/mod.rs:32-101` |

The crate sources are not on disk; protocol details below marked MEMORY come from
recollection of graphql-ws-client 0.11 and are consistent with the strings found in the
binary (`connection_init`, `connection_ack`, `subscribe`, `Event::Next/Error/Complete/
ConnectionAck/Ping/Pong`, "expected a connection_ack or ping, got", "Unexpected message while
waiting for ack", "connection dropped", "unknown subscription", "too many acknowledges",
"Service unavailable. keep-alive failure").

### 4.2 Handshake

| Item | Value | Source |
|---|---|---|
| URL | `ChannelState::ws_server_url()`: the server root with scheme `http->ws` / `https->wss`, path replaced by `/graphql/v2`, query and fragment removed. For `http://127.0.0.1:8787` -> `ws://127.0.0.1:8787/graphql/v2`. A separately supplied websocket address wins | `crates/warp_core/src/channel/state.rs:71-83, 167-183, 197-206, 337-344`, `object.rs:682` |
| Method/path | `GET /graphql/v2` with `Upgrade: websocket`, `Connection: Upgrade`, `Sec-WebSocket-Version: 13`, `Sec-WebSocket-Key` | tungstenite client (BINARY) |
| Subprotocol offered | `Sec-WebSocket-Protocol: graphql-transport-ws` (the newer graphql-ws protocol, not the legacy `graphql-ws` subprotocol of subscriptions-transport-ws) | `subscriptions/mod.rs:12, 50-51`, `crates/websocket/src/lib.rs:109-115` |
| Subprotocol in the answer | must be `graphql-transport-ws`. Missing -> handshake error "Server sent no subprotocol"; different -> "Server sent an invalid subprotocol" | BINARY (tungstenite `SubProtocolError`), MEMORY for the exact rule |
| `Authorization` header | **absent** | `object.rs:661-669, 693`; `crates/websocket/src/lib.rs:178-192` |
| Extra handshake headers | only `iap_headers()`, empty without an IAP provider (a user-supplied server clears `iap_config`, `state.rs:180`) | `crates/warp_server_client/src/base_client.rs:567-572` |
| `Origin`, `Cookie`, `User-Agent` | not sent. WIRE (Task 3): the upgrade carries exactly `connection`, `host`, `sec-websocket-key`, `sec-websocket-protocol`, `sec-websocket-version`, `upgrade` | |
| `Host` | authority of the URL, e.g. `127.0.0.1:8787` | |
| TLS | rustls with the platform certificate verifier for `wss` | `native.rs:24-25, 34` |
| Proxy | `HTTPS_PROXY`/`HTTP_PROXY`/`ALL_PROXY` honoured via CONNECT, `NO_PROXY` respected, no loopback exception | `native.rs:27-54`, `proxy.rs:42-56, 158-175` |

A non-101 answer (401, 403, 404, 426 ...) makes `connect` fail with tungstenite
`Error::Http`; the client logs `CloudObjects::Listener: websocket connection failed to
connect or finished with an error; trying again: failed to create websocket connection: ...`
(`listener.rs:366-368`, `subscriptions/mod.rs:50-53`) and enters the retry policy of 4.8.

Server implications (`server/src/http.rs:97-133`):
- the `authenticate` middleware must let `GET /graphql/v2` with `Upgrade: websocket`
  through without the bearer header, keep refusing `Origin` / `Sec-Fetch-Site` (a browser
  page always sends `Origin` on a websocket handshake; the terminal does not), and keep the
  loopback `Host` rule for the tokenless mode;
- the socket must be treated as unauthenticated until a valid `connection_init` arrives,
  with a short deadline for it;
- `axum` needs its `ws` feature (`server/Cargo.toml:17` has none) and
  `WebSocketUpgrade::protocols(["graphql-transport-ws"])`.

### 4.3 `connection_init`

First frame from the client, a text frame:

```json
{"type":"connection_init","payload":{"authorization":"Bearer <token>"}}
```

| Payload key | Value | When present | Source |
|---|---|---|---|
| `authorization` | `Bearer ` + the same token as HTTP requests | whenever the auth token is header-based. `Credentials::Test` maps to `local_token::auth_token()` in the `skip_login` build | `object.rs:665-669`, `crates/warp_server_auth/src/credentials.rs:91-96, 158-165` |
| `X-Warp-Client-Version` | app version | only if `ChannelState::app_version()` is set; it is `None` in this build (graphql-notes section 0) | `object.rs:672-677`, `crates/http_client/src/lib.rs:31` |

The key is the lower-case header name `authorization` (`http::header::AUTHORIZATION.as_str()`,
`crates/http_client/src/lib.rs:15`); accept it case-insensitively. If the terminal has no
token configured the payload is `{}` (WIRE, Task 3; treat a missing key like a missing
header on HTTP). With `WARP_LOCAL_TOKEN` set it is `{"authorization":"Bearer <token>"}` (WIRE).

Then (MEMORY, graphql-ws-client `ClientBuilder::build`):

| Server sends while the client waits | Client reaction |
|---|---|
| `{"type":"connection_ack"}` (optional `payload`) | proceeds to subscribe |
| `{"type":"ping"}` | replies `{"type":"pong"}`, keeps waiting |
| `{"type":"pong"}`, websocket Ping/Pong frames | ignored |
| any other message type | sends Close code 4950 "Unexpected message while waiting for ack", fails with "expected a connection_ack or ping, got <type>" |
| Close frame / EOF | fails ("connection dropped" or the close code and reason) |
| nothing | **waits forever**: no timeout in the app (`subscriptions/mod.rs:54-60`) or, by default, in the library |

Any failure here surfaces as `failed to initialize graphql subscription` and counts as a
failed attempt (4.8). Rejecting a bad token: send Close with code 4403 ("Forbidden") after
`connection_init`; never leave the socket silent.

### 4.4 `subscribe`

Sent immediately after the ack (MEMORY for the envelope; payload keys are cynic's):

```json
{"id":"<id>","type":"subscribe",
 "payload":{"query":"subscription GetWarpDriveUpdates {\n  warpDriveUpdates {\n ...","variables":null,"operationName":"GetWarpDriveUpdates"}}
```

- One subscription per connection, no variables (`GetWarpDriveUpdates::build(())`,
  `object.rs:679`; root struct `crates/graphql/src/api/subscriptions/get_warp_drive_updates.rs:9-13`).
- `id` is chosen by the library: the first `subscribe` carries `"0"` (WIRE, Task 3). **Echo
  whatever arrives**; a `next` with another id is not delivered.
- `variables` is the serialisation of `()`: JSON `null`, sent; `operationName` is
  `"GetWarpDriveUpdates"` (WIRE, Task 3; the query text is 13 301 bytes).
- The subscription has no arguments and no filter: the server decides what this connection
  may see (here: everything of the single user).

Query text, RECONSTRUCTED, not length-checked (fragments as in 2.2; the `AIConversation`
branch is abbreviated):

```graphql
subscription GetWarpDriveUpdates {
  warpDriveUpdates {
    __typename
    ... on ObjectActionOccurred { history { <HISTORY> } }
    ... on ObjectContentUpdated {
      lastEditor { displayName email photoUrl uid }
      object {
        __typename
        ... on AIConversation { <long selection, crates/graphql/src/api/ai.rs:214-228; never produced by this server> }
        ... on Folder { name <METADATA> <PERMISSIONS> isWarpPack }
        ... on GenericStringObject { format <METADATA> <PERMISSIONS> serializedModel }
        ... on Notebook { data title aiDocumentId <METADATA> <PERMISSIONS> }
        ... on Workflow { data <METADATA> <PERMISSIONS> }
      }
    }
    ... on ObjectDeleted { objectUid }
    ... on ObjectMetadataUpdated { <METADATA> }
    ... on ObjectPermissionsUpdated { objectUid <PERMISSIONS> userProfiles { displayName email photoUrl uid } }
    ... on TeamMembershipsChanged { teamMembershipsLastUpdatedTs }
    ... on AmbientTaskUpdated { taskId taskUpdatedTs }
  }
}
```

Fragment order follows the enum (`get_warp_drive_updates.rs:15-27`). The server should not
parse this; recognise the operation by `operationName` or by the `subscribe` type alone.

As soon as `subscribe` has been written the client marks the stream ready
(`subscriptions/mod.rs:62`), which drives the refresh decision of 4.9. It does not wait for
any server message.

### 4.5 Update messages (server -> client)

Envelope for all of them (text frame):

```text
{"id":"<id from subscribe>","type":"next","payload":{"data":{"warpDriveUpdates":{ "__typename":"...", ... }}}}
```

`M`, `P` as in 2.4; all field rules of 2.3 apply. Dispatch:
`app/src/workspaces/gql_convert.rs:1552-1598`, then `update_manager.rs:1242-1285`. Each
delivered message logs `Received <name> message in CloudObjects::Listener` at INFO
(`listener.rs:311-315`).

| `__typename` | Body (besides `__typename`) | Client action | Source |
|---|---|---|---|
| `ObjectContentUpdated` | `"lastEditor": null` or a profile `{"displayName":..,"email":..,"photoUrl":..,"uid":".."}`; `"object": {"__typename":"Notebook" / "Workflow" / "Folder" / "GenericStringObject", <fields of that type as in 2.2>}` | Unknown uid: insert as new object (`ObjectCreated`). Known uid: content applied **only if `revisionTs` is strictly newer** than the local revision; then the metadata part is applied if `metadataLastUpdatedTs` is strictly newer. If the local object has pending edits the content becomes a pending conflict instead of overwriting. `lastEditor` is upserted into user profiles. SQLite updated. A preference object also triggers settings application | `update_manager.rs:1291-1352`, `generic_cloud_object.rs:151-165` |
| `ObjectMetadataUpdated` | `"metadata": M` | Known uid and strictly newer `metadataLastUpdatedTs`: overwrite `currentEditorUid`, `trashedTs`, parent folder, `creatorUid`; emit editor-changed / moved / trashed / untrashed; SQLite updated. Unknown uid: ignored ("object does not exist in-memory, ignoring"). Never touches content or `revisionTs` | `update_manager.rs:1356-1383`, `persistence.rs:591-664`, `cloud_object/mod.rs:668-677` |
| `ObjectDeleted` | `"objectUid": "<22 chars>"` | Remove object and its action history from memory and SQLite; unknown uid is a no-op | `update_manager.rs:1385-1392, 4692-4727` |
| `ObjectPermissionsUpdated` | `"objectUid": "..", "permissions": P, "userProfiles": null or [profile]` | Ignored if the local permissions timestamp is >= `permissions.lastUpdatedTs`. Known uid: replace permissions. **Unknown uid: treated as "access granted" and fetched with `GetCloudObject`.** Profiles upserted | `update_manager.rs:1563-1626` |
| `ObjectActionOccurred` | `"history": {"actions": null or [action], "latestProcessedAtTimestamp": Time, "latestTimestamp": Time or null, "objectType": "Workflow", "uid": ".."}` | Replace the object's action history if the client has none or the incoming `latestProcessedAtTimestamp` is >= its own; SQLite updated. `latestProcessedAtTimestamp: null` or unknown `objectType` -> message dropped with a warning | `update_manager.rs:1394-1401, 4010-4030`, `schema/util.rs:61-91` |
| `TeamMembershipsChanged` | `"teamMembershipsLastUpdatedTs": Time` | Immediately sends `GetWorkspacesMetadataForUser` and an out-of-band `GetUpdatedCloudObjects`. Usable as a generic "re-poll now" nudge | `update_manager.rs:1093-1099` |
| `AmbientTaskUpdated` | `"taskId": "..", "taskUpdatedTs": Time` | Ignored: `AmbientAgentsRTC` is locked off | `update_manager.rs:1279-1283`, `crates/warp_features/src/lib.rs:1156` |
| anything else | | conversion error "Unexpected WarpDriveUpdate variant", logged at WARN, **connection stays open** | `gql_convert.rs:1596`, `subscriptions/mod.rs:79-88` |

Action records inside `history.actions`:

```json
{"__typename":"SingleAction","actionType":"EXECUTED","processedAtTimestamp":"2026-12-20T10:00:01.000000Z","timestamp":"2026-12-20T10:00:00.000000Z"}
{"__typename":"BundledActions","actionType":"EXECUTED","count":3,"latestProcessedAtTimestamp":"2026-12-20T10:00:01.000000Z","latestTimestamp":"2026-12-20T10:00:00.000000Z","oldestTimestamp":"2026-12-19T10:00:00.000000Z"}
```

Complete example, a notebook edited on another terminal:

```json
{"id":"1","type":"next","payload":{"data":{"warpDriveUpdates":{
  "__typename":"ObjectContentUpdated",
  "lastEditor":null,
  "object":{"__typename":"Notebook","data":"# Runbook\n\nnew text\n","title":"Runbook","aiDocumentId":null,
    "metadata":{"creatorUid":"test_user_uid","currentEditorUid":"test_user_uid","isWelcomeObject":false,
      "lastEditorUid":"test_user_uid","metadataLastUpdatedTs":"2026-12-20T10:00:00.000000Z",
      "parent":{"__typename":"Space","uid":"test_user_uid","type":"User"},
      "revisionTs":"2026-12-20T10:05:00.500000Z","trashedTs":null,"uid":"nb00000000000000000001"},
    "permissions":{"guests":[],"lastUpdatedTs":"2026-12-20T09:00:00.000000Z","anyoneLinkSharing":null,
      "space":{"uid":"test_user_uid","type":"User"}}}}}}}
```

Deletion and metadata examples:

```json
{"id":"1","type":"next","payload":{"data":{"warpDriveUpdates":{"__typename":"ObjectDeleted","objectUid":"nb00000000000000000009"}}}}
{"id":"1","type":"next","payload":{"data":{"warpDriveUpdates":{"__typename":"TeamMembershipsChanged","teamMembershipsLastUpdatedTs":"2026-12-20T10:00:00.000000Z"}}}}
```

Which message for which server-side event (INFERRED from the handlers):

| Event on the server | Message(s) |
|---|---|
| object created; content or title/name updated | `ObjectContentUpdated` |
| trash, untrash, move, edit lock taken/released | `ObjectMetadataUpdated` |
| permanent delete, empty trash | one `ObjectDeleted` per uid, descendants included |
| object run recorded (`RecordObjectAction`) | `ObjectActionOccurred` |
| guests / link sharing changed | `ObjectPermissionsUpdated` (not needed by this server) |

### 4.6 Errors in messages

| Server sends | Client result | Source |
|---|---|---|
| `next` whose payload has a non-empty `errors` array (with or without `data`) | subscription stops with `Error in subscription message: <first error>. Stopping websocket.`; counts as a failed attempt | `subscriptions/mod.rs:66-73` |
| `next` with `data: null` and no errors | WARN `Failed to transform stream message: missing response data ...`; connection stays | `object.rs:685-689`, `subscriptions/mod.rs:85-87` |
| `next` whose `data` cannot be deserialised (missing key, bad enum such as `space.type`) | the stream item is an error: `Message received in subscriptions stream has error: ...`; counts as a failed attempt (MEMORY: decode errors are stream errors) | `subscriptions/mod.rs:91-96` |
| `next` with a valid envelope but an object the converter rejects (unknown GSO format, bad workflow JSON, unknown typename) | WARN, message skipped, connection stays | `subscriptions/mod.rs:79-88` |
| `{"type":"error","id":..,"payload":[{"message":".."}]}` | MEMORY: forwarded as a response with `errors`, hence the first row | |
| `{"type":"complete","id":..}` | MEMORY: stream ends; `Ok(())`; treated as a normal end (4.8) | `subscriptions/mod.rs:64, 100` |
| unknown `type`, non-JSON text | MEMORY: library closes with a 4xxx code and the stream ends | |

One malformed message can therefore cost a failed attempt; six in a row end live updates
(0.5). Validate outgoing messages against the rules of 2.3.

### 4.7 Ping/pong and keep-alive

| Direction | Behaviour | Source |
|---|---|---|
| client -> server | Sends nothing periodically. Keep-alive is off by default in graphql-ws-client and the app does not enable it; there is no read timeout either | `subscriptions/mod.rs:54-60` (no keep-alive call), MEMORY |
| server `{"type":"ping"}` | client answers `{"type":"pong"}` | MEMORY |
| server websocket Ping frame | tungstenite answers with a Pong frame automatically | MEMORY |
| dead peer | The client cannot notice a silently dead connection (half-open TCP). Only CPU sleep/wake and network Offline/Online abort and reopen it | `listener.rs:168-232` |

Recommendation: the server sends a websocket Ping (or protocol `ping`) every 20-30 s and
drops connections that do not answer, so that at least the server side frees resources. The
10-minute poll is what repairs a client stuck on a dead socket.

### 4.8 End of stream, reconnect and backoff

`listener.rs:302-377`. One `get_warp_drive_updates` call = one `spawn_with_retry_on_error`
with `LISTENER_RETRY_STRATEGY` (5 retries, linear 25 s, +0..60 % jitter = 25-40 s;
`retry_strategies.rs:41-45`; the comment there says "10-40 s", the code gives 25-40 s).

| How the attempt ends | Classified as | What happens next |
|---|---|---|
| Stream ends without error (`complete`, or MEMORY: orderly close / EOF) | success | `last_disconnected_at = now`; reconnect after `max(0, 30 s - connection lifetime)`, with a **fresh** retry budget (`listener.rs:348-365`) |
| Handshake refused, `connection_init` rejected, error in a message, transport error | failure | WARN, retry after 25-40 s; the budget of 5 is shared by all failures of this call, however long each connection lived (`listener.rs:366-368`) |
| 6th failure in a row | final | `report_error!("CloudObjects::Listener websocket connection failed")`, **no further attempt** (`listener.rs:369-371`) |
| Network Offline | aborted | `last_disconnected_at = now`; reopened on Online (`listener.rs:210-231`) |
| CPU will sleep / was awakened | aborted / reopened | `listener.rs:179-200` |

Recommendation for server shutdown or restart: send `{"type":"complete","id":<id>}` and
then a normal Close (1000), so the client classifies the end as success and reconnects
after at most 30 s with a fresh budget. UNKNOWN whether a bare Close or a TCP reset is
classified as success or failure (section 10).

### 4.9 Catch-up after reconnect

When the stream becomes ready (`listener.rs:250-300`):

| Situation | Action |
|---|---|
| first connection since start | none; the startup poll covers it |
| reconnected < 60 s after the last disconnect | none; "the periodic poll will catch any missed updates" (up to 12 minutes later) |
| reconnected >= 60 s after | one `GetUpdatedCloudObjects` after a random 0-30 s delay |

So a restart of the server that the client bridges in under a minute leaves a window in
which changes made by other terminals are only picked up by the next periodic poll. The
server can close that window itself: after `subscribe`, push a `TeamMembershipsChanged`
message (which makes the client re-poll at once; cost: one extra
`GetWorkspacesMetadataForUser`), or replay recent updates. Stale or duplicate replays are
harmless because of the timestamp comparisons in 4.5.

---

## 5. When the subscription is opened and closed

`listener.rs:57-61, 101-166, 234-239`:

| Opens when | Detail |
|---|---|
| at construction, if the SQLite cache already contains at least one object with `is_welcome_object == false` | includes unsynced, client-id-only and trashed objects; includes preference / profile / MCP generic string objects, not just what the Drive panel shows (`persistence.rs:1117-1121`) |
| on any `CloudModelEvent` after which such an object exists | e.g. the first poll returns one, or the user creates one locally (even while the server is unreachable) |
| on `UserWorkspacesEvent::TeamsChanged` when the user has a team | not reachable with `workspaces: []` |

Once `should_subscribe_to_updates` is true it never becomes false: "Once we start
websockets, we don't stop" (`listener.rs:57-61`). Deleting every object does not close the
socket. It is closed only by the aborts in 4.8 and by process exit; there is no logout in
this build.

If the endpoint refuses the upgrade:
- six attempts over about 2.5-3.5 minutes, then silence until Offline->Online / wake /
  restart (0.5, 4.8);
- Drive still converges through the periodic poll (10-12 min) and through each terminal's
  own writes, because every mutation answer updates the writing terminal directly;
- the refresh-on-reconnect of 4.9 never runs, since the stream never becomes ready.

So polling alone gives eventual consistency with a worst-case delay of about 12 minutes
plus retry time; "live" needs the websocket.

---

## 6. Echo and de-duplication

There is **no client or connection id** anywhere: not in mutation variables
(`requestContext` only carries OS and version), not in the `connection_init` payload (4.3),
not in the subscription. All terminals present the same token and the same user uid. The
server cannot tell which websocket belongs to the terminal that sent an HTTP mutation, so it
cannot exclude the originator. The client is written for a server that echoes: "occasionally
echo'd back updates from RTC will result in a conflict" (`persistence.rs:262-266`).

De-duplication is by timestamp only:

| Message | Rule | Effect of an echo of the terminal's own change |
|---|---|---|
| content (`ObjectContentUpdated`) | applied only if `revisionTs` > local revision (`update_manager.rs:1308-1315`) | **after** the mutation answer was processed: equal revision, ignored ("in memory revision is greater or equal ..."). **Before** it: newer than local, and the object still counts as having pending changes, so the echo is parked as a conflict; when the answer arrives the conflict is cleared because its revision is <= the new one (`update_manager.rs:426-438`, `persistence.rs:267-283`). Net effect nil |
| metadata | applied only if `metadataLastUpdatedTs` > local (`persistence.rs:603-605`) | ignored once the answer was processed; applied (same values) before |
| permissions | ignored if local timestamp >= incoming (`update_manager.rs:1563-1577`) | ignored |
| delete | idempotent | no-op |
| action history | replace if incoming `latestProcessedAtTimestamp` >= local | harmless |
| create, echo arrives **before** the create answer | uid unknown -> inserted as a second object; when the answer arrives the local object is re-keyed to the server uid and overwrites the echoed copy in memory (`persistence.rs:153-165`) | a duplicate entry may flash in the Drive panel; UNKNOWN what the two SQLite rows do (section 10) |

Recommendations:
1. Broadcast to all connections, originator included (there is no alternative), but **only
   after the HTTP response of the mutation has been written**. That makes "echo before
   answer" a rare race instead of the rule.
2. Use the same `revisionTs` / `metadataLastUpdatedTs` in the mutation answer and in the
   broadcast, and make both strictly monotonic per object (a second change within the same
   microsecond must still get a larger value), because every comparison is strict.
3. Keep `revisionTs` unchanged for metadata-only events and `metadataLastUpdatedTs`
   unchanged for content-only events (INFERRED from the two-part rule at
   `update_manager.rs:1287-1290`).

A second terminal with unsent local edits that receives another terminal's content update
gets a conflict: notebooks show the conflict banner (`app/src/notebooks/notebook.rs:2059,
2114, 2235`), workflows / env vars / workflow enums are overwritten with the server copy
when their own update is rejected (`update_manager.rs:1709-1865`).

---

## 7. The sync queue

`app/src/server/sync_queue.rs`. In-memory FIFO with dependencies; one request in flight per
object; `DEFAULT_RETRY_OPTION` = 3 retries after 1 s, 2 s, 4 s, no jitter (`:40-43`).

### 7.1 Persistence and offline behaviour

| Question | Answer | Source |
|---|---|---|
| Is the queue persisted? | Not as a queue. Each object's row has `is_pending`; content is always written to SQLite first. At start the queue is rebuilt: one `CreateObject` (no server id yet) or one `Update*` (full current content, `revision: None`) per pending object, plus one item per pending object action | `lib.rs:2358-2390`, `sync_queue.rs:222-264` |
| Edits made while unreachable | Kept in memory and SQLite; several edits to one object collapse into the latest content after a restart. Nothing is dropped | same |
| Order | Queue order, except that an item waits for its dependencies: an update waits for earlier create/updates of the same object; a workflow waits for the enums it references; items with unmet dependencies are skipped over | `sync_queue.rs:424-470, 594-650, 704-716` |
| When does it run? | Only while `should_dequeue`: set by every successful `GetUpdatedCloudObjects`, cleared on network Offline. Not running before the first successful poll | `sync_queue.rs:375, 388-396, 704-710`, `update_manager.rs:745, 1062` |
| Going Online again | poll restarts; its success restarts the queue | `update_manager.rs:740-742` |

### 7.2 Create-then-update of an unacknowledged object

- New objects get a `ClientId` (`Client-<uuid v4>`, `ids.rs:17-39`). An update enqueued
  before the create is answered carries the client id and depends on the create item
  (`sync_queue.rs:594-613`).
- On create success the queue records `client id -> server uid` (`:1556-1561`), rewrites
  dependants (`:1774-1823`) and patches the new revision into queued updates of that object
  (`:655-702, 1567-1570`). The model re-keys the object and emits `ObjectSynced`
  (`persistence.rs:142-173`); SQLite row updated (`update_manager.rs:323-327`).
- The queued update is then sent with the server uid and `revisionTs` = the revision
  returned by the create. After each successful update the returned revision is patched
  into later queued updates the same way (`:1528-1529`). Hence the server must compare an
  update's `revisionTs` with its stored revision, and the create/update answers must return
  the exact stored value.
- Updates rebuilt after a restart have `revisionTs: null` (`sync_queue.rs:236`,
  `update_object_queue_item(None)`). INFERRED: null means "do not check"; the server should
  accept it unconditionally.
- A workflow that references a not-yet-created enum is never sent with a client id inside
  (`:463-470, 615-650`); after the enum is created the workflow JSON is rewritten
  (`update_manager.rs:371-398`).
- Generic string objects carry their client id to the server (`clientId` in
  `GenericStringObjectInput`, `object.rs:340`); notebooks, workflows and folders do not, so
  **a create whose answer is lost is sent again and produces a duplicate** unless the
  server de-duplicates by other means. (Detail in the mutation notes.)

### 7.3 Outcomes per server answer

"Failure" below means: the item leaves the queue, dependants are failed too
(`:1831-1944`), the object gets sync status `Errored` (still counted as pending,
`crates/cloud_objects/src/cloud_object/mod.rs:631-643`), `retry_count` is incremented in
SQLite (`update_manager.rs:1672-1706`), a failure indicator is shown. Nothing retries it
while the terminal runs except the user's "Retry" menu item (`update_manager.rs:592-615`).
**At the next start it is queued again** (7.1). `retry_count` is only written, never read
(grep), so this repeats on every start, forever.

| Server answer | Create | Update |
|---|---|---|
| success | re-key to server uid, mark synced, continue | store revision, mark synced when no request is in flight, continue (`update_manager.rs:426-470`) |
| transport error, any non-200, undecodable body, `{"errors":[..]}` without data, unknown `__typename` | retried 3 times (1, 2, 4 s), then Failure | same |
| `UserFacingError` (any kind except the next row) | no retry; "Denied": an object in a team space is moved to the personal space and re-queued, otherwise Failure with the server's message shown (`sync_queue.rs:1352-1364, 1582-1596`, `update_manager.rs:503-523, 1628-1670`) | treated as a plain error: 3 retries, then Failure (`object.rs:240-242, 488-490, 564-566`) |
| `UserFacingError` with `GenericStringObjectUniqueKeyConflict` | no retry; objects that opt in (`should_clear_on_unique_key_conflict`) are **deleted locally**, others Failure; queue continues (`object.rs:377-382`, `sync_queue.rs:1365-1377`, `update_manager.rs:1679-1702`) | n/a |
| update rejected (`...UpdateRejected` carrying the conflicting server object) | n/a | not a failure, not retried. Notebook and execution profile: status `InConflict`, server copy kept beside the local one, not re-queued at next start (`InConflict` is not "pending"). Workflow, env vars, workflow enum: local copy overwritten by the server copy. Folder, preference, AI fact, MCP server and the rest: ignored (last write wins) (`sync_queue.rs:1535-1548`, `update_manager.rs:547-561, 1709-1865`) |

After a Failure the queue goes on with the next item, **unless** the error is a connection
error (`reqwest` `is_connect`), an authentication error, or HTTP 401/403: then dequeuing
pauses until the next `dequeue` call, i.e. the next successful poll or the next enqueue
(`sync_queue.rs:1697-1736`).

Answers that make the client drop local data: only the unique-key conflict (local delete)
and a rejection for workflow / env vars / enum (local overwrite). Answers that make it retry
"forever" (once per start): everything in the Failure rows. So the "not available" answer
for a hidden feature must not be given to plain creates/updates of supported types, or each
start repeats them.

Object actions (`RecordObjectAction`): same retry option; on final failure the pending
action is removed locally, not re-queued (`sync_queue.rs:1098-1170, 1679-1695`,
`update_manager.rs:573-579`).

Online-only operations (trash, untrash, delete, empty trash, move, edit lock, permissions)
bypass the queue: 3 retries after 0.5, 1, 2 s (`update_manager.rs:85-90`), then the
optimistic local change is rolled back. They are simply unavailable while the server is
down.

---

## 8. Notebook edit locks as seen by sync

| Aspect | Fact | Source |
|---|---|---|
| Wire field | `metadata.currentEditorUid` (string or null) on the notebook, protected by `metadataLastUpdatedTs` | `crates/graphql/src/api/object.rs:10-21`, `cloud_object/mod.rs:668-677` |
| In polls | part of every returned object's metadata; applied only with a strictly newer `metadataLastUpdatedTs` (or equal under `forceRefresh`). So taking/releasing the lock must advance `metadataLastUpdatedTs` or polling clients never see it | `persistence.rs:591-664` |
| Over the subscription | `ObjectMetadataUpdated` (or inside `ObjectContentUpdated`); a changed editor emits `NotebookEditorChangedFromServer` | `persistence.rs:625-633` |
| Mutations | `GrabNotebookEditAccess`, `GiveUpNotebookEditAccess`; both return the full metadata, which the client stores | `object.rs:593-644`, `update_manager.rs:4066-4195` |
| Who is "me" | `currentEditorUid == own user uid` -> `CurrentUser`. Own uid is `test_user_uid` on every terminal | `view.rs:97-109`, `user.rs:175` |
| Other editor, active | open in view mode; if this terminal was editing and the server names another *active* editor, it is switched to view mode | `notebook.rs:1657-1659`, `active_notebook_data.rs:80-90` |
| Other editor, idle | treated as free when **both** `now - revisionTs` and `now - metadataLastUpdatedTs` exceed `EDITOR_TIMEOUT_DURATION_MINUTES` = 15 minutes; the client then grabs the lock optimistically | `view.rs:22, 116-141`, `notebook.rs:1650-1656` |
| No editor / self | lock grabbed optimistically on entering edit mode (local state first, request after) | `notebook.rs:1639-1649, 1107-1127`, `update_manager.rs:4078-4081` |
| Grab fails | optimistic grab: logged, **edit access stays** locally; non-optimistic: failure event | `update_manager.rs:4113-4131` |
| Release | on leaving edit mode / closing, if the editor is the current user: local null first, then the request; failure only logged | `notebook.rs:900-909`, `update_manager.rs:4145-4195` |
| Client-side timers | notebook content is saved every 2 s while dirty (`SAVE_PERIOD`); no heartbeat renews the lock. The 15-minute idleness is computed from the object's two timestamps, so every content save renews it implicitly | `notebook.rs:117`, `view.rs:116-128` |

For this server: store whatever uid grabs the lock (always `test_user_uid`), return it in
`currentEditorUid`, advance `metadataLastUpdatedTs` on grab and release, broadcast
`ObjectMetadataUpdated`. Since both terminals see themselves as the editor, the lock is
cosmetic; a crashed terminal's stale lock does no harm for the same reason. Real protection
between terminals comes from the revision check on `UpdateNotebook` (7.2, 7.3).

---

## 9. Drive UI that involves other people or Warp-hosted services

This section comes from a separate sweep of the UI code; the gates marked (checked) were
re-read for these notes, the other line references were not individually re-verified.

Baseline:
- `has_warp_accounts()` is `!cfg!(feature = "skip_login")`, false here
  (`app/src/features.rs:22-24`, checked).
- `SharedWithMe`, session-sharing and team/billing flags are locked off
  (`crates/warp_features/src/lib.rs:1146-1207`, checked for `SharedWithMe` at `:1150`).
- The local user is never "anonymous or logged out" (`user.rs:183`,
  `crates/warp_server_auth/src/auth_state.rs:370-372`), so gates built on
  `is_anonymous_or_logged_out()` do not hide anything.
- `object_link()` returns `None` without accounts (`app/src/cloud_object/mod.rs:699-702`,
  checked); with accounts it would be `server_root_url()/drive/<type>/<name>-<uid>`
  (`cloud_object/mod.rs:723-729`), i.e. the configured server, not a Warp host.
- Without a team, link sharing and direct sharing default to *allowed*
  (`app/src/workspaces/user_workspaces/team_workspace_settings.rs:445-456, 495-528`), so an
  open share dialog shows the invite form and the link-sharing row
  (`app/src/drive/sharing/dialog/mod.rs:904-912`).

| Entry point | Rendered / registered at | Existing gate | Hidden in login-free build? | Server call / GraphQL op |
|---|---|---|---|---|
| Drive context menu "Share" (notebook, workflow, env vars) | `app/src/drive/index.rs:4802-4811` | `can_edit() && has_warp_accounts()` `index.rs:4802` (checked) | yes | opens share dialog |
| Drive folder context menu "Share" | `index.rs:4575-4583` | inside `object_link()` is-some `index.rs:4558-4559` | yes | share dialog |
| Drive "Copy link" (folder, objects) | `index.rs:4566-4573, 4792-4801` | `object_link()` | yes | none (clipboard) |
| Drive "Open on Desktop" | `index.rs:4813-4829` | `object_link()` + app-installed check | yes | none |
| Pane header Share / Copy-link button | `app/src/pane_group/pane/view/header/sharing.rs:187-220` | `is_sharing_dialog_enabled` needs `has_warp_accounts()` `sharing.rs:79-80` (checked) | yes | share dialog |
| Keybinding / palette "Share pane" (`pane:share_pane_contents`) | `app/src/pane_group/pane/view/mod.rs:47-53, 478-480`; `app/src/app_menus.rs:619` | context key only if `is_sharing_dialog_enabled` `pane/view/mod.rs:451-456` | yes | share dialog |
| Notebook / workflow / env-var overflow "Copy link", "Open on Desktop" | `notebooks/notebook.rs:1421-1446`; `workflows/workflow_view.rs:3179-3199`; `env_vars/view/menus.rs:373-381` | `object_link()` | yes | none |
| **Onboarding block "Share <name>" button** | `app/src/terminal/view/block_onboarding/onboarding_drive_sharing_block.rs:94-128`; inserted from `terminal/view.rs:14683-14707`; trigger `workspace/view.rs:18752-18766, 8325-8357` | only `is_anonymous_or_logged_out` (`workspace/view.rs:8329`, checked) and the one-time setting `sharing_onboarding_block_shown` | **no**: shown once after the first personal object is created successfully | `WorkspaceAction::OpenObjectSharingSettings` (`workspace/view.rs:25604-25605`) -> `DriveIndex::toggle_share_dialog` (`index.rs:4993-5020`), which checks only `is_anonymous_or_logged_out` (`index.rs:5000`, checked) |
| **Deep link `<scheme>://drive/{notebook,workflow}?id=..&invitee_email=..`** | `app/src/uri/mod.rs:320-380`; `workspace/view.rs:8582-8591, 17174-17183`; `notebook.rs:1667-1678`; `workflow_view.rs:841-851` | `drive` host accepted without a flag (`uri/mod.rs:146`) | **no** (when such a URL reaches the app) | same dialog, invitee pre-filled (`index.rs:5012-5013`) |
| Share dialog: invite by email | `drive/sharing/dialog/mod.rs:1448, 1643-1665` | `can_edit_access && can_direct_link_share` (default true) | no, once the dialog is open | `update_manager.rs:2481` -> `object.rs:1250` -> **AddObjectGuests** |
| Share dialog: change guest access | `dialog/mod.rs:1148-1215` | `can_edit_access` | no, once open | `update_manager.rs:2481 / 2507` -> **AddObjectGuests** / **UpdateObjectGuests** (`object.rs:1291`) |
| Share dialog: remove guest | `dialog/mod.rs:1081-1101` | `can_edit_access` | no, once open | `update_manager.rs:2540` -> **RemoveObjectGuest** (`object.rs:1322`) |
| Share dialog: "Anyone with the link" | `dialog/mod.rs:1976, 2070, 2963-2973` | `can_anyone_with_link_share` (default true) | no, once open | `update_manager.rs:2437-2455` -> **SetObjectLinkPermissions** (`object.rs:1196`) or **RemoveObjectLinkPermissions** (`object.rs:1224`) |
| Share dialog: "Copy link" | `dialog/mod.rs:2773-2830` | `object_link()` via `drive/sharing/mod.rs:51-55` | yes (row renders empty) | none |
| Share dialog: "Inherited from <folder>" link | `drive/sharing/dialog/inheritance.rs:55-67` | only inside an open dialog | only when the dialog is open | reopens dialog for the folder |
| "Remove" (leave a shared object) | `index.rs:4609-4619, 4859-4868` | `SharedWithMe && can_leave()` | yes | **LeaveObject** (`object.rs:1175`) |
| "Shared with me" section | `user_workspaces/mod.rs:708-712` | `SharedWithMe` | yes | n/a |
| "Create a team" / "Join team" sections | `index.rs:728-746, 2394-2405` | `has_teams || !has_warp_accounts()` -> empty (`index.rs:733`, checked) | yes | none |
| Team header "add teammates" | `index.rs:1465-1471, 3174-3211` | a team space exists | only when the server reports a team | none (opens settings) |
| "Move to <Team>" (Drive menu, notebook overflow, drag-and-drop onto a team) | `index.rs:4757-4779, 3293-3358, 5558`; `notebook.rs:1383-1403` | a team space exists; online | only when the server reports a team | `update_manager.rs:2936 -> 2192` -> **TransferNotebookOwner** / **TransferWorkflowOwner** / **TransferGenericStringObjectOwner** (`object.rs:965, 982, 999`) |
| Team limit banner "Compare plans" | `index.rs:4233-4290, 5292-5317` | team at tier limit | only with a team | opens `server_root_url` + billing path (`user_workspaces/mod.rs:281-288`) |
| Team payment banner "Manage billing" | `index.rs:5281-5291` | team delinquent | only with a team | **StripeBillingPortal** (`app/src/server/server_api/workspace.rs:90-97`) |
| "Shared objects creation denied" modal | `index.rs:3331, 3345, 3453, 3580, 3594, 3626, 3647` | team capacity | only with a team | none |
| Personal object limit card / anonymous sign-up prompt | `index.rs:3979-3985, 5235-5259`; `auth_manager.rs:784-791` | `personal_object_limits()` is None; not anonymous | yes | n/a |
| Import | `index.rs:3793, 4586-4595, 5371`; `drive/import/queue.rs:182-240` | none relevant | no (own server only) | **CreateFolder / CreateNotebook / CreateWorkflow / CreateGenericStringObject** |
| Export | `index.rs:4848-4857`; `drive/export.rs` | none | no | none: purely local |
| Retry | `index.rs:4622-4629, 4922-4929` | online + errored | no (own server) | re-queues create/update (`update_manager.rs:592`) |
| Revert to server | `index.rs:4631-4640, 4931-4939, 3929-3939` | online + errored + server id | no (own server) | **GetCloudObject** (`object.rs:921`) |
| Trash / Restore / Delete forever / Empty trash | `index.rs:4873-4884, 4943-4961, 1636-1662` and per-view menus | online | no (own server) | **TrashObject / UntrashObject / DeleteObject / EmptyTrash** (`object.rs:1022-1113`) |
| Folder moves (drag-and-drop) | `index.rs:5558 -> 3293` | online | no (own server) | **MoveObject** (`object.rs:1115`) |
| Session sharing from Drive | none found | flags off | yes | n/a |

Not hidden today and able to reach people-facing operations:

1. The onboarding block's "Share" button and the `drive` deep link both open the full share
   dialog, from which **AddObjectGuests, UpdateObjectGuests, RemoveObjectGuest,
   SetObjectLinkPermissions, RemoveObjectLinkPermissions** can be sent. One
   `has_warp_accounts()` check at the top of `DriveIndex::toggle_share_dialog`
   (`index.rs:4993`) closes both; the same check in
   `check_and_trigger_drive_sharing_onboarding_block` (`workspace/view.rs:8325`) keeps the
   block from appearing at all.
2. Everything in the "only with a team" rows becomes reachable if the server ever reports a
   team in `GetWorkspacesMetadataForUser`. Not reporting one (section 3) is the gate.

Server side, the answer "not available" for these mutations should be a `UserFacingError`
(the client shows the message and rolls back the optimistic change; they are online-only
operations, not queue items, so nothing is retried at the next start): `object.rs:1215-1217,
1241-1243, 1282-1284, 1313-1315, 1348-1350`. `Transfer*Owner` treats any non-success variant
as `false` (`object.rs:976-979`).

---

## 10. UNKNOWN list (questions for a live experiment)

Items marked **ANSWERED (Task 3)** were settled by the first run against the real terminal;
evidence in the "Findings from the first Drive run (Task 3)" section of
`docs/superpowers/plans/2026-12-20-drive-store.md`.

Third-party protocol behaviour (sources absent; section 4 MEMORY items):

1. Does the client fail the handshake when the 101 answer lacks `Sec-WebSocket-Protocol`,
   and when it names another protocol? (Expected: yes, both.) Task 3 only showed that an
   answer naming `graphql-transport-ws` is accepted.
2. Exact first frames: is the `connection_init` payload key `authorization` (lower case)?
   What `id` does the first `subscribe` carry ("0" or "1")? Is `variables` sent as `null` or
   omitted? Is `operationName` present? What is the exact subscription query text?
   **ANSWERED (Task 3):** key `authorization` (lower case); id `"0"`; `variables: null` sent;
   `operationName: "GetWarpDriveUpdates"`; query 13 301 bytes (4.4 has its shape).
3. While waiting for `connection_ack`, is there really no timeout? (Stub that accepts the
   upgrade and stays silent; watch for a retry log line.)
4. How is the end of a connection classified: (a) `complete` then Close 1000, (b) bare Close
   1000, (c) Close 4403 after `connection_init`, (d) TCP reset, (e) server process killed.
   For each: "Websocket for CloudObjects::Listener is done; restarting after Ns" (success)
   or "... failed to connect or finished with an error; trying again" (failure)?
5. Does a protocol-level `{"type":"error"}` message end the subscription as a failure, and
   does a `next` with an undecodable `data` do so too, or is it skipped?
6. Does the client answer protocol `ping` with `pong`, and websocket Ping frames with Pong?
   Does it ever send either unprompted? Task 3: no client ping within 20 s of the ack.
7. After the sixth failed attempt, is the websocket really never retried while the network
   stays Online? How does `NetworkStatus` behave when only the companion server (loopback)
   goes away: does the terminal go Offline, which would re-arm the listener on recovery?
8. With `HTTP_PROXY` set and no `NO_PROXY`, does the websocket to `127.0.0.1` go to the
   proxy (expected: yes) while HTTP requests do not?

Client behaviour not settled from source:

9. Right after the first successful poll with zero objects, does the terminal create
   anything by itself (default execution profile, preference objects, MCP objects)? I.e.
   does the websocket open within seconds of the first successful poll on a fresh profile?
   **ANSWERED (Task 3): yes.** Four `JsonPreference` objects in two `BulkCreateObjects`
   (see 1.5); the upgrade follows 16 ms after the first is answered.
10. If the user switches settings sync on, how many `JsonPreference` objects does the first
    sync upload (`BulkCreateObjects`), and does that alone open the websocket?
11. `local_token::auth_token()` with no token configured: is the `connection_init` payload
    `{}`, and are HTTP requests sent without `Authorization`?
    **ANSWERED (Task 3):** the payload is `{}` (`AuthToken::NoAuth`,
    `crates/warp_server_auth/src/local_token.rs:33-38`).
12. Echo of a create that overtakes its HTTP answer: does the Drive panel show a duplicate,
    and what remains in `object_metadata` afterwards (two rows, one row, constraint error)?
13. Trashing a folder: does the client derive "trashed" for the children from the parent,
    or does it expect `trashedTs` (and an `ObjectMetadataUpdated`) per child?
14. Does `forceRefresh: true` with a pending local edit really put that object into
    conflict (2.5 step 2 says it must), and how does the user get out of it for a workflow?
15. `revisionTs: null` on an update rebuilt after restart (7.2): confirm it is sent as null
    and that accepting it unconditionally leads to a clean "synced" state.
16. A response timestamp with nanosecond precision: confirm the predicted loop (object
    re-sent on every poll after a restart) to justify the microsecond rule.
17. Is a uid containing characters outside `[A-Za-z0-9]` (e.g. `_`) handled everywhere
    (SQLite keys, links)? The test helper uses `test_uid...` with underscores
    (`ids.rs:267-279`), which suggests yes.
18. Does a `TeamMembershipsChanged` message with `workspaces: []` cause anything besides the
    two refresh requests (4.9 proposes it as a re-poll nudge)?
19. Is the `drive` URL scheme registered with the desktop for this build, so that the deep
    link of section 9 can actually reach the app?
20. Does the one-time "Share" onboarding block really appear after the first object is
    created against the companion server? **ANSWERED (Task 3): yes** ("Sharing in Warp
    Drive ... Share e2e-workflow" in the terminal pane after `CreateWorkflow`).

Server semantics that are only inferred (the real server is not available):

21. For `forceRefresh: false`, does the real server return an object when only `actionsTs`
    differs, or only its `actionHistories` entry?
22. Is there an automatic purge of old trash that the client expects (a "deleted after N
    days" label would need one)?
23. Should `metadataLastUpdatedTs` advance on content updates? The client treats the two
    clocks as independent; the recommendation in section 6 assumes it should not.
