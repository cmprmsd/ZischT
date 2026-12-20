# Drive store: object operations over GraphQL

Source tree: `/home/user/Tmp/warp-local/upstream` (paths below are relative to it unless absolute).
State read: HEAD `3aed4eb` (patch 0008) plus uncommitted working-tree edits in 12 files, none of
them in the files cited here. Method and conventions follow `docs/research/graphql-notes.md`
sections 0 and C. **RECONSTRUCTED** = derived from the cynic structs and schema, not captured
from the wire. **UNKNOWN** = could not be established from source on disk. **UNVERIFIED** =
relies on cynic/chrono behaviour whose source is not on disk.

Line numbers were taken while reading and a sample was re-checked at the end; a few ranges in
UM/CM/SQ may be off by a handful of lines, so search for the named function if a range looks wrong.
Nothing here was tested against a running client except the one size check in 0.10.

Crate names: the brief's `crates/warp_graphql` is the directory `crates/graphql` (package
`warp_graphql`); the schema is `crates/warp_graphql_schema/api/schema.graphql` ("schema:" below).
`ServerId`/`ClientId`/`SyncId` live in `crates/cloud_objects/src/ids.rs`
(`app/src/server/ids.rs` only re-exports). The client trait is
`crates/cloud_object_client/src/lib.rs:201-372` (`ObjectClient`); its real implementation is
`app/src/server/server_api/object.rs` ("object.rs" below).

Abbreviations: UM = `app/src/server/cloud_objects/update_manager.rs`, SQ =
`app/src/server/sync_queue.rs`, CM = `app/src/cloud_object/model/persistence.rs` (CloudModel),
CO = `crates/cloud_objects/src/cloud_object/mod.rs`.

---

## 0. Things that will surprise an implementer (read first)

1. **`fake_object_client.rs` is not a reference server.** It implements five methods for cloud
   preferences only; every other method is `unimplemented!()`
   (`app/src/server/cloud_objects/fake_object_client.rs:1-15, 272-459`). It encodes no trash,
   move, folder or conflict semantics. See section 8.
2. **Nothing is ever written until one `GetUpdatedCloudObjects` succeeds.** The sync queue starts
   dequeuing only in `on_changed_objects_fetched` (UM:1061-1062; SQ:375 `should_dequeue: false`,
   SQ:707). A failed poll is retried after 2 s, 4 s, 8 s, then not again for **10 minutes**
   (`app/src/server/retry_strategies.rs:19-28`, UM:701-727).
3. **The client does not compare revisions on objects it receives.** Whatever the poll returns
   replaces local content (or becomes a "conflict" if there are unsent edits)
   (`crates/cloud_objects/src/cloud_object/generic_cloud_object.rs:151-165`). The server alone
   decides what "changed" means. Returning unchanged objects is not harmless: see 5.4.
4. **Timestamps must have at most microsecond precision.** Revisions and metadata timestamps are
   stored in SQLite as integer microseconds (`crates/cloud_object_persistence/src/objects.rs:196,
   458, 465, 565-568`); a nanosecond-precision server timestamp would no longer equal what the
   client sends back after a restart, and every revision check would reject.
5. **Server uids must be exactly 22 characters and must not contain `-`.** Any other length is
   silently truncated/left-padded with `0` in release builds and panics in debug builds
   (`crates/cloud_objects/src/ids.rs:159-231`). See section 6.
6. **`TrashObject` and `MoveObject` ignore the `success` boolean**; any HTTP 200 that decodes is
   treated as success (UM:2062, UM:4263). `DeleteObject`/`EmptyTrash` remove locally **only the
   uids listed in `deletedUids`**, so descendants of a deleted folder must be listed (UM:4692-4707,
   CM:321-345).
7. **`RecordObjectAction` fails client-side unless `history.latestProcessedAtTimestamp` is
   non-null**, although the schema allows null
   (`app/src/server/graphql/schema/util.rs:83-88`).
8. **`BulkCreateObjects` echoes client ids and they are parsed**: each `clientId` in the response
   must be the exact `Client-<uuid>` string from the request or the whole response is an error
   (object.rs:289-290). Notebook, workflow and folder creates never send a client id at all.
9. **A different operation follows every successful poll**: `GetCloudEnvironmentsQuery`
   (UM:1075-1078, 1121-1140). Failure only logs a warning. See 1.20.
10. The first poll of a fresh profile was captured by the stub
    (`/home/user/Tmp/warp-local/build/pkg-stub/requests.jsonl`, 4 attempts at 12:36:43/46/50/59,
    `body_bytes` 9026). The reconstructed query below predicts exactly 9026 bytes with
    `forceRefresh:true` and four empty lists, so the shared fragments in section 2 are
    byte-length-exact.

---

## 1. Operation inventory

Transport for all: `POST {server_root}/graphql/v2?op=<Name>`, JSON body
`{"query": "...", "variables": {...}, "operationName": "<Name>"}`
(`crates/graphql/src/client.rs:109-151`). `<Name>` is the Rust root struct name. Every operation
takes `$requestContext: RequestContext!` (shape in graphql-notes.md section 0) and, except 1.20,
`$input`. Dispatch on `op`; do not parse the query.

| # | op / operationName | kind | root field | input type | sent by (object.rs) | trigger |
|---|---|---|---|---|---|---|
| 1.1 | `GetUpdatedCloudObjects` | query | `updatedCloudObjects` | `UpdatedCloudObjectsInput` | 703-919 | start-up poll, every 10 min +-20%, out-of-band refresh (UM:617-731) |
| 1.2 | `GetCloudObject` | query | `cloudObject` | `CloudObjectInput` | 921-963 | open object not in memory; "revert" of an errored object (UM:1470-1555; `app/src/drive/index.rs:3929-3938`, `app/src/notebooks/notebook.rs:1553-1560`, `app/src/workflows/workflow_view.rs:673-679`, `app/src/env_vars/view/env_var_collection.rs:629`) |
| 1.3 | `CreateNotebook` | mutation | `createNotebook` | `CreateNotebookInput` | 389-450 | sync queue (SQ:1219-1225) |
| 1.4 | `UpdateNotebook` | mutation | `updateNotebook` | `UpdateNotebookInput` | 452-495 | sync queue (SQ:722-735) |
| 1.5 | `CreateWorkflow` | mutation | `createWorkflow` | `CreateWorkflowInput` | 155-204 | sync queue (SQ:1226-1232) |
| 1.6 | `UpdateWorkflow` | mutation | `updateWorkflow` | `UpdateWorkflowInput` | 206-247 | sync queue |
| 1.7 | `CreateFolder` | mutation | `createFolder` | `CreateFolderInput` | 497-542 | sync queue (SQ:1233-1239) |
| 1.8 | `UpdateFolder` | mutation | `updateFolder` | `UpdateFolderInput` | 544-571 | sync queue (rename, UM:4729-4747) |
| 1.9 | `CreateGenericStringObject` | mutation | `createGenericStringObject` | `CreateGenericStringObjectInput` | 328-387 | sync queue (SQ:1240-1310) |
| 1.10 | `UpdateGenericStringObject` | mutation | `updateGenericStringObject` | `UpdateGenericStringObjectInput` | 573-591 | sync queue |
| 1.11 | `BulkCreateObjects` | mutation | `bulkCreateObjects` | `BulkCreateObjectsInput` | 249-326 | sync queue (SQ:953-1078); callers: settings sync (`app/src/settings/cloud_preferences_syncer.rs:887`), `app/src/tui_onboarding_markers.rs:316` |
| 1.12 | `MoveObject` | mutation | `moveObject` | `MoveObjectInput` | 1115-1141 | online-only (UM:2027-2133) |
| 1.13 | `TrashObject` | mutation | `trashObject` | `TrashObjectInput` | 1022-1037 | online-only (UM:4228-4339) |
| 1.14 | `UntrashObject` | mutation | `untrashObject` | `UntrashObjectInput` | 1039-1065 | online-only (UM:4341-4477) |
| 1.15 | `DeleteObject` | mutation | `deleteObject` | `DeleteObjectInput` | 1067-1088 | online-only (UM:4487-4600) |
| 1.16 | `EmptyTrash` | mutation | `emptyTrash` | `EmptyTrashInput` | 1090-1113 | online-only (UM:4602-4690) |
| 1.17 | `GrabNotebookEditAccess` | mutation | `grabNotebookEditAccess` | `UpdateNotebookEditAccessInput` | 593-617 | online-only (UM:4066-4139; `app/src/notebooks/notebook.rs:1112-1125`) |
| 1.18 | `GiveUpNotebookEditAccess` | mutation | `giveUpNotebookEditAccess` | `UpdateNotebookEditAccessInput` | 619-644 | online-only (UM:4145-4189) |
| 1.19 | `RecordObjectAction` | mutation | `recordObjectAction` | `RecordObjectActionInput` | 1143-1173 | sync queue (SQ:1098-1168); e.g. workflow run (`app/src/terminal/view.rs:13313-13333, 26692, 26898`, `app/src/terminal/input.rs:15113`) |
| 1.20 | `GetCloudEnvironmentsQuery` | query | `getCloudEnvironments` | none | 1357-1384 | after every successful poll (UM:1078) |

Operations in object.rs that a single personal user cannot reach in this build (no teams, Share
menu removed by patch 0007 `app/src/drive/index.rs` hunk, `SharedWithMe` locked off
`crates/warp_features/src/lib.rs:1150`): `TransferNotebookOwner`, `TransferWorkflowOwner`,
`TransferGenericStringObjectOwner` (object.rs:965-1020, only from `move_object_to_drive` when the
destination owner differs, UM:2991-3022), `LeaveObject` (1175-1194), `SetObjectLinkPermissions`,
`RemoveObjectLinkPermissions`, `AddObjectGuests`, `UpdateObjectGuests`, `RemoveObjectGuest`
(1196-1355). Leaving them at 404 is safe. The websocket subscription `GetWarpDriveUpdates`
(object.rs:650-701) is out of scope here; note only that it starts as soon as the client holds one
non-welcome object (`app/src/server/cloud_objects/listener.rs:101-120, 152-168`).

Retry classes (apply to "HTTP error" rows below; `spawn_with_retry_on_error` retries on any `Err`
until `remaining_retry_count == 0`, `crates/warpui_core/src/core/model/context.rs:315-369`):

| class | waits before retries | total attempts | defined |
|---|---|---|---|
| sync queue | 1 s, 2 s, 4 s | 4 | SQ:40-43 |
| online-only | 0.5 s, 1 s, 2 s | 4 | UM:86-90 |
| periodic poll | 2 s, 4 s, 8 s (+-20%) then next poll in 10 min +-20% | 4 | retry_strategies.rs:19-28 |
| out-of-band poll | 0.1 s, 0.5 s, 2.5 s (+-50%) | 4 | retry_strategies.rs:33-38 |
| `GetCloudObject`, `GetCloudEnvironmentsQuery` | none | 1 | UM:1479, UM:1123 |

"Err" below means the object.rs method returned `Err`, which the transport also does for HTTP !=
200, undecodable bodies and `data: null` (graphql-notes.md section C.4). After the last sync-queue
attempt the queue keeps going unless the error is a connect error, HTTP 401/403 or an auth error,
in which case it stalls (SQ:1697-1736).

---

## 2. Shared wire shapes

### 2.1 Scalars and enums

| GraphQL | wire | Rust | notes |
|---|---|---|---|
| `Time` | RFC 3339 string | `ServerTimestamp(chrono::DateTime<Utc>)`, derived serde (`crates/graphql/src/scalars/time.rs:5-6`) | schema:4444-4448. Client output is chrono's default (`Z` suffix, 0/3/6/9 fractional digits - UNVERIFIED). Server must emit <= 6 fractional digits (0.4). |
| `ID` | string | `cynic::Id` | |
| `ObjectType` | `AIConversation` `Folder` `GenericStringObject` `Notebook` `Workflow` | `crates/graphql/src/api/object.rs:23-37` | has fallback on read |
| `OwnerType`, `SpaceType` | `User` `Team` | `object_permissions.rs:30-36`, `object.rs:98-104` | **no fallback**: any other string fails the whole response |
| `AccessLevel` | `Editor` `Full` `Viewer` | `object_permissions.rs:72-80` | no fallback |
| `GenericStringObjectFormat` | see section 9 | `generic_string_object.rs:14-40` | fallback `Unknown` on read |
| `UniquePer` | `User` | `generic_string_object.rs:48-52` | |
| `ActionType` | `EXECUTED` | `object_actions.rs:6-9`, schema:216-218 | no fallback |
| `CloudObjectEventEntrypoint` | `Blocklist` `DriveIndex` `ImportModal` `Onboarding` `ResourceCenter` `TeamSettings` `UniversalSearch` `Unknown` `UpgradePage` | `object.rs:69-89` | telemetry only; client default `Unknown`, Drive UI sends `DriveIndex` (CO:800-812, 884-898) |

Input objects serialise every field in struct order; `None` is an explicit `null`
(graphql-notes.md section 0; confirmed again by the 9026-byte check).

### 2.2 Named selection fragments (RECONSTRUCTED, used in every query below)

Notation: `name { ... }` is a sub-selection; `[T]` after a name is only a reminder of the type.

```
CONTAINER   = __typename
              ... on FolderContainer { folderUid }
              ... on Space { uid type }
META        = metadata { creatorUid currentEditorUid isWelcomeObject lastEditorUid
                         metadataLastUpdatedTs parent { CONTAINER } revisionTs trashedTs uid }
PERM        = permissions { guests { accessLevel source { CONTAINER }
                                     subject { __typename
                                               ... on UserGuest { firebaseUid }
                                               ... on PendingUserGuest { email }
                                               ... on TeamGuest { uid } } }
                            lastUpdatedTs
                            anyoneLinkSharing { accessLevel source { CONTAINER } }
                            space { uid type } }
NOTEBOOK    = data title aiDocumentId META PERM
WORKFLOW    = data META PERM
FOLDER      = name META PERM isWarpPack
GSO         = format META PERM serializedModel
RC          = responseContext { serverVersion }
OK_UPDATE   = ... on ObjectUpdateSuccess { lastEditorUid revisionTs }
HISTORY     = actions { __typename
                        ... on BundledActions { actionType count latestProcessedAtTimestamp
                                                latestTimestamp oldestTimestamp }
                        ... on SingleAction { actionType processedAtTimestamp timestamp } }
              latestProcessedAtTimestamp latestTimestamp objectType uid
PROFILE     = displayName email photoUrl uid
GALLERY     = description galleryItemId instructionsInMarkdown
              jsonTemplate { json variables { key allowedValues } } template title version
UFE         = ... on UserFacingError {
                error { __typename
                        ... on PlatformError { message detail info { errorMessage code httpStatus
                              userFacingMessages { format message } detail retryable isUserError
                              metadata { key value } debug metricsCategory traceId } }
                        ... on SharedObjectsLimitExceeded { limit objectType message }
                        ... on PersonalObjectsLimitExceeded { limit objectType message }
                        ... on AccountDelinquencyError { message }
                        ... on GenericStringObjectUniqueKeyConflict { message }
                        ... on BudgetExceededError { message }
                        ... on PaymentMethodDeclinedError { message }
                        ... on InvalidAttachmentError { message }
                        message }
                RC }
```

Sources: `crates/graphql/src/api/object.rs:10-21, 91-117`, `object_permissions.rs:8-21, 48-86`,
`notebook.rs:8-15`, `workflow.rs:6-11`, `folder.rs:6-13`, `generic_string_object.rs:6-12`,
`object_actions.rs:11-42`, `user.rs:3-9`, `mcp_gallery_template.rs:3-27`, `error.rs:7-80`,
`response_context.rs:3-6`. Every result union is selected as
`__typename ... on <XOutput> { ... } UFE`.

Example of the exact text layout (2-space indent, trailing blank line), `TrashObject`:

```graphql
mutation TrashObject($input: TrashObjectInput!, $requestContext: RequestContext!) {
  trashObject(input: $input, requestContext: $requestContext) {
    __typename
    ... on TrashObjectOutput {
      success
      responseContext {
        serverVersion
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
  (... UFE continues as above ...)
```

Argument order is `input, requestContext` except `BulkCreateObjects`, `UntrashObject` and
`GrabNotebookEditAccess`, which use `requestContext, input`
(`mutations/bulk_create_objects.rs:22`, `untrash_object.rs:24`, `grab_notebook_edit_access.rs:18`).

Predicted `len(json(query)) + len(opName)` for a size check against a stub log (add 220 for the
wrapper and `requestContext` on the capture machine, plus the length of `"input":{...},`):
CreateWorkflow 3069, UpdateWorkflow 3549, CreateNotebook 3106, UpdateNotebook 3594, CreateFolder
3059, UpdateFolder 1603, CreateGenericStringObject 3178, UpdateGenericStringObject 3657,
BulkCreateObjects 3560, MoveObject 1941, TrashObject 1545, UntrashObject 1956, DeleteObject 1569,
EmptyTrash 1559, GrabNotebookEditAccess 2006, GiveUpNotebookEditAccess 2012, RecordObjectAction
2053, GetUpdatedCloudObjects 8707 (**observed**: 8707 + 220 + 99 = 9026).

### 2.3 JSON values for the fragments (single personal user)

Nullability from the schema; "must be present" follows graphql-notes.md C.5 (send every selected
key, `null` for nullable ones - UNVERIFIED but safe).

`META` value (schema:2757-2769; conversion CO:921-944):

| key | schema | value to send | client use |
|---|---|---|---|
| `creatorUid` | `ID` nullable | `"test_user_uid"` or null | stored; display only |
| `currentEditorUid` | `ID` nullable | null, or `"test_user_uid"` while the edit lock is held | notebook edit lock (section 4.6) |
| `isWelcomeObject` | `Boolean!` | `false` | true folders auto-open once (CM:1736-1749); objects with true do not start the websocket |
| `lastEditorUid` | `ID` nullable | `"test_user_uid"` or null | display only |
| `metadataLastUpdatedTs` | `Time!` | see section 5 | gate for metadata updates |
| `parent` | `Container!` union | `{"__typename":"Space","uid":"test_user_uid","type":"User"}` at drive root, `{"__typename":"FolderContainer","folderUid":"<22>"}` in a folder | only `FolderContainer` is read (-> `folder_id`); anything else, including an unknown typename, means root (CO:925-930) |
| `revisionTs` | `Time!` | see section 5 | |
| `trashedTs` | `Time` nullable | null or trash time | non-null = trashed |
| `uid` | `ID!` | 22-char uid | |

`PERM` value (schema:2775-2786; conversion CO:946-968):

| key | schema | value to send | client use |
|---|---|---|---|
| `guests` | `[ObjectGuest!]!` | `[]` | ignored while `SharedWithMe` is off (CO:461-489, 507-520) but each entry must still convert: unknown `subject.__typename` or unknown `source.__typename` fails the whole object (CO:1007-1009, 1038-1040) |
| `lastUpdatedTs` | `Time!` | fixed per object | echoed back as `permissionsTs` in the poll |
| `anyoneLinkSharing` | `LinkSharing` nullable | `null` | |
| `space` | `Space!` (plain object, **no `__typename` needed**) | `{"uid":"test_user_uid","type":"User"}` | becomes the object's owner (CO:1045-1059). `type` must be `User` or `Team` |

Reference object used in the examples below:

```json
"metadata": {"creatorUid":"test_user_uid","currentEditorUid":null,"isWelcomeObject":false,
  "lastEditorUid":"test_user_uid","metadataLastUpdatedTs":"2026-12-20T10:00:00.000001Z",
  "parent":{"__typename":"Space","uid":"test_user_uid","type":"User"},
  "revisionTs":"2026-12-20T10:00:00.000001Z","trashedTs":null,"uid":"Nb00000000000000000001"},
"permissions": {"guests":[],"lastUpdatedTs":"2026-12-20T10:00:00.000001Z",
  "anyoneLinkSharing":null,"space":{"uid":"test_user_uid","type":"User"}}
```

`UFE` value, minimal:

```json
{"__typename":"UserFacingError",
 "error":{"__typename":"GenericStringObjectUniqueKeyConflict","message":"already exists"},
 "responseContext":{"serverVersion":null}}
```

Only `error.message` is ever shown (`crates/graphql/src/client.rs:237-249`); the only typename any
object operation special-cases is `GenericStringObjectUniqueKeyConflict` (object.rs:316-321,
377-382). `PlatformError` needs the whole non-null `info` block (schema:5063-5075);
`AccountDelinquencyError`, `BudgetExceededError`, `PaymentMethodDeclinedError`,
`InvalidAttachmentError` need only `message`. An unlisted typename should hit the fallback
`UserFacingErrorFallback { message }` (`error.rs:30-38`) - UNVERIFIED, see UNKNOWN 3.

`Owner` input value (`object_permissions.rs:23-28`, CO:1061-1075): always
`{"uid":"test_user_uid","type":"User"}` for the local user; the client always sends the uid even
though the schema says it is only needed for teams (schema:2823-2831).

---

## 3. Sync-queue operations (create / update / bulk create / record action)

Local behaviour common to all creates: the object already exists locally under a `ClientId` with
status `InFlight(1)` (`generic_cloud_object.rs:97-133`); the request is sent only once the parent
folder (if any) has a server id (SQ:1191-1203).

`CreateCloudObjectResult` (`crates/cloud_objects/src/cloud_object/creation.rs:43-53`):
`Success { created_cloud_object }` | `UserFacingError(String)` |
`GenericStringObjectUniqueKeyConflict`.
`UpdateCloudObjectResult<T>` (`update.rs:6-14`): `Success { revision_and_editor }` |
`Rejected { object: T }`.

### 3.1 Create outcomes (1.3, 1.5, 1.7, 1.9)

| server answer | object.rs result | client effect |
|---|---|---|
| `<X>Output` | `Success` | client id -> server id in memory and SQLite, permissions and `creatorUid` taken from the response, revision and `metadataLastUpdatedTs` stored, status `NoLocalChanges`, queued updates for the object get the new revision (SQ:1551-1583, UM:314-425, CM:142-173). Toast "created" for user-initiated creates (`app/src/cloud_object/toast_message.rs:22`). |
| `UserFacingError`, any typename except the unique-key one | `Ok(UserFacingError(message))` - **not retried** | `CreationFailureReason::Denied` -> object marked `Errored`, toast shows `message` verbatim (UM:503-523, 1628-1670; toast_message.rs:52-54). (For a team object the client would move it to the personal drive and retry; not applicable.) |
| `UserFacingError` with `GenericStringObjectUniqueKeyConflict` (GSO creates only) | `Ok(GenericStringObjectUniqueKeyConflict)` | if the model says `should_clear_on_unique_key_conflict` (preferences, execution profiles) the local object is deleted from memory and SQLite, otherwise `Errored` (UM:471-486, 1672-1707). Queue continues (SQ:1367-1380). |
| unknown result typename | `Err("Failed to create ... due to unknown variant")` | retried (sync-queue class), then as HTTP error |
| HTTP error / undecodable | `Err` | 4 attempts, then `CreationFailureReason::Other` -> `Errored`, toast "Failed to create <name>" (SQ:1386-1395, UM:487-502) |

In a create response the client reads only: `metadata.uid`, `metadata.lastEditorUid`,
`metadata.metadataLastUpdatedTs`, `metadata.creatorUid`, `permissions` (all of it, converted), and
the revision. **Where the revision is read from differs per operation:**

| op | revision taken from | ref |
|---|---|---|
| `CreateNotebook` | top-level `revisionTs` | object.rs:430 |
| `CreateWorkflow` | top-level `revisionTs` | object.rs:184 |
| `CreateGenericStringObject` | top-level `revisionTs` | object.rs:363 |
| `CreateFolder` | `folder.metadata.revisionTs` (no top-level field) | object.rs:522 |
| `BulkCreateObjects` | `objects[i].genericStringObject.metadata.revisionTs` (top-level `revisionTs` selected but ignored) | object.rs:292 |

Always make the two equal.

### 3.2 `CreateNotebook`

Variables (`mutations/create_notebook.rs:17-26`, schema:1136-1144; filled at object.rs:405-416):

| field | type | client value |
|---|---|---|
| `aiDocumentId` | `String` | null unless the notebook is an AI planning document (uuid-like `AIDocumentId` string) |
| `conversationId` | `String` | null normally |
| `data` | `String` | always sent: the notebook body text (opaque to the server) |
| `entrypoint` | enum! | 2.1 |
| `initialFolderId` | `ID` | parent folder server uid or null |
| `owner` | `Owner!` | 2.3 |
| `title` | `String` | null when the title is empty (`app/src/notebooks/mod.rs:82-84`) |

Selection: `__typename ... on CreateNotebookOutput { notebook { NOTEBOOK } RC revisionTs } UFE`.

```json
{"data":{"createNotebook":{"__typename":"CreateNotebookOutput",
  "notebook":{"data":"# body","title":"My notebook","aiDocumentId":null,
              "metadata":{...},"permissions":{...}},
  "responseContext":{"serverVersion":null},
  "revisionTs":"2026-12-20T10:00:00.000001Z"}}}
```

`notebook.data`, `notebook.title` are `String!` (send `""` for an untitled notebook).

### 3.3 `UpdateNotebook`

Variables (`update_notebook.rs:56-62`, schema:4741-4751; object.rs:459-467;
`app/src/notebooks/mod.rs:137-151`):

| field | type | client value |
|---|---|---|
| `data` | `String` | always the full body |
| `revisionTs` | `Time` | the revision the edit was based on; in practice always set (`revision_ts.or(object.metadata.revision)`, notebooks/mod.rs:112) |
| `title` | `String` | always the full title |
| `uid` | `ID!` | notebook uid |

Selection: `__typename ... on UpdateNotebookOutput { RC update { __typename ... on
NotebookUpdateRejected { conflictingNotebook { NOTEBOOK } revisionTs } OK_UPDATE } } UFE`.

```json
{"data":{"updateNotebook":{"__typename":"UpdateNotebookOutput",
  "responseContext":{"serverVersion":null},
  "update":{"__typename":"ObjectUpdateSuccess","lastEditorUid":"test_user_uid",
            "revisionTs":"2026-12-20T10:05:00.000002Z"}}}}
```

Rejected: `"update":{"__typename":"NotebookUpdateRejected","conflictingNotebook":{NOTEBOOK
value},"revisionTs":"<current>"}`. `ObjectUpdateSuccess.lastEditorUid` is `ID!` (schema:2802-2805).

### 3.4 `CreateWorkflow` / `UpdateWorkflow`

Create variables (`create_workflow.rs:123-129`, schema:1197-1202): `data: String!` (JSON text of
the workflow, section 9), `entrypoint`, `initialFolderId: ID`, `owner: Owner!`.
Selection: `__typename ... on CreateWorkflowOutput { RC workflow { WORKFLOW } revisionTs } UFE`.

Update variables (`update_workflow.rs:56-61`, schema:4802-4811): `data: String!`,
`revisionTs: Time` (set in practice, `app/src/workflows/mod.rs:284`), `uid: ID!`.
Selection: `__typename ... on UpdateWorkflowOutput { RC update { __typename OK_UPDATE ... on
WorkflowUpdateRejected { conflictingWorkflow { WORKFLOW } revisionTs } } } UFE`.

Responses as 3.2/3.3 with `workflow` / `conflictingWorkflow`. A returned `workflow.data` must
parse as the client's `Workflow` JSON or the conversion fails
(`crates/cloud_object_models/src/server_cloud_object.rs:205-218`) - echo what was stored.

### 3.5 `CreateFolder` / `UpdateFolder`

Create variables (`create_folder.rs:40-45`, schema:1056-1060): `initialFolderId: ID`,
`name: String!`, `owner: Owner!`. No entrypoint, no client id.
Selection: `__typename ... on CreateFolderOutput { folder { FOLDER } RC } UFE`.

```json
{"data":{"createFolder":{"__typename":"CreateFolderOutput",
  "folder":{"name":"Scripts","metadata":{...},"permissions":{...},"isWarpPack":false},
  "responseContext":{"serverVersion":null}}}}
```

Update variables (`update_folder.rs:62-66`, schema:4654-4657): `name: String!`, `uid: ID!`.
**No revision**: folders are last-write-wins (object.rs:544-571; SQ:750-758 passes `None`).
Selection: `__typename ... on UpdateFolderOutput { RC update { lastEditorUid revisionTs } } UFE`
(`update` is a plain `ObjectUpdateSuccess`, not a union: no `__typename`).

### 3.6 `CreateGenericStringObject` / `UpdateGenericStringObject` / `BulkCreateObjects`

`GenericStringObjectInput` (`generic_string_object.rs:72-80`, schema:1836-1843):

| field | type | client value |
|---|---|---|
| `clientId` | `ID!` | `"Client-<uuid v4>"` (`ClientId::to_hash`, ids.rs:19-23, 47-51) |
| `entrypoint` | enum! | 2.1 |
| `format` | enum! | section 9 |
| `initialFolderId` | `ID` | folder uid or null |
| `serializedModel` | `String!` | JSON text, opaque |
| `uniquenessKey` | `{key: String!, uniquePer: UniquePer!}` or null | section 9 |

Create variables: `{"input":{"genericStringObject":{...},"owner":{...}}}`
(`create_generic_string_object.rs:46-50`).
Selection: `__typename ... on CreateGenericStringObjectOutput { clientId genericStringObject {
GSO } RC revisionTs } UFE`.

```json
{"data":{"createGenericStringObject":{"__typename":"CreateGenericStringObjectOutput",
  "clientId":"Client-6f1c0f5e-1a2b-4c3d-8e9f-000000000001",
  "genericStringObject":{"format":"JsonEnvVarCollection","metadata":{...},"permissions":{...},
                         "serializedModel":"{\"title\":\"dev\",\"description\":null,\"vars\":[]}"},
  "responseContext":{"serverVersion":null},
  "revisionTs":"2026-12-20T10:00:00.000001Z"}}}
```

`clientId` is `ID!` and must be present; the single-create path does not read it (object.rs:356-375).

Update variables (`update_generic_string_object.rs:59-64`, schema:4666-4674):
`revisionTs: Time`, `serializedModel: String!`, `uid: ID!`. `revisionTs` is non-null for every
format except `JsonPreference`, for which the client deliberately sends null ("last write wins",
`app/src/settings/cloud_preferences.rs:32-35`;
`app/src/cloud_object/model/generic_string_model.rs:285-292`).
Selection: `__typename ... on UpdateGenericStringObjectOutput { RC update { __typename ... on
GenericStringObjectUpdateRejected { conflictingGenericStringObject { GSO } revisionTs } OK_UPDATE
} } UFE`. A rejected object whose `format` is unknown to the client is an `Err`
(`app/src/server/graphql/schema/mod.rs:90-92`).

Bulk variables (`bulk_create_objects.rs:48-57`, schema `BulkCreateObjectsInput`):
`{"input":{"genericStringObjects":{"objects":[GenericStringObjectInput...],"owner":{...}}}}`.
`genericStringObjects` is always non-null from this client (object.rs:256).
Selection: `__typename ... on BulkCreateObjectsOutput { genericStringObjects { objects { clientId
genericStringObject { GSO } RC revisionTs } } RC } UFE`.

```json
{"data":{"bulkCreateObjects":{"__typename":"BulkCreateObjectsOutput",
  "genericStringObjects":{"objects":[
     {"clientId":"Client-6f1c0f5e-1a2b-4c3d-8e9f-000000000001",
      "genericStringObject":{"format":"JsonPreference","metadata":{...},"permissions":{...},
                             "serializedModel":"{\"storage_key\":\"FontSize\",\"value\":14.0,\"platform\":\"Global\"}"},
      "responseContext":{"serverVersion":null},
      "revisionTs":"2026-12-20T10:00:00.000001Z"}]},
  "responseContext":{"serverVersion":null}}}}
```

Bulk outcomes (object.rs:279-325, SQ:1019-1074; `BulkCreateCloudObjectResult`, creation.rs:57-65):

| server answer | result | client effect |
|---|---|---|
| output with `genericStringObjects` | `Success { created_cloud_objects }` | each element handled like a single create success, matched to the local object by `clientId` |
| output with `genericStringObjects: null` | `Err("No generic string objects found ...")` | retried, then all objects `Errored` |
| any `clientId` not of the form `Client-<uuid>` | `Err("invalid client id")` | same |
| `UserFacingError` + `GenericStringObjectUniqueKeyConflict` | `GenericStringObjectUniqueKeyConflict` | **every** object of the request is treated as a unique-key conflict (preferences: all deleted locally and re-read from the next poll) |
| other `UserFacingError` | `Err(message)` | retried, then all `Errored` |

An object the server created but did not list in `objects` stays `InFlight` locally forever
(nothing clears it) - list every created object.

### 3.7 Update outcomes (1.4, 1.6, 1.8, 1.10)

| server answer | object.rs result | client effect |
|---|---|---|
| `ObjectUpdateSuccess` | `Success { revision, last_editor_uid }` | revision and last editor stored; later queued updates of the same object are rewritten to carry the new revision (SQ:655-701, 1519-1537); pending conflict cleared if `conflict.revision <= new revision` (CM:267-284); status back to `NoLocalChanges` when no more requests are in flight (UM:426-470). Toast: toast_message.rs:30-35. |
| `<X>UpdateRejected` | `Rejected { object }` (not an error, not retried) | `SyncQueueEvent::ObjectUpdateRejected` -> UM `handle_conflicting_object` (UM:1709-1865), per type below; `OperationSuccessType::Rejection` |
| `UserFacingError` (e.g. not found) | `Err(message)` | 4 attempts, then `ObjectUpdateFailure` -> status `Errored`, toast "Failed to update <name>" (SQ:1495-1503, UM:524-546, toast_message.rs:55-57). The Drive row then offers retry / revert; revert issues `GetCloudObject` with `ForceOverwrite` (`app/src/drive/index.rs:3929-3938`). |
| unknown union typename / HTTP error | `Err` | same as previous row |

What a rejection does (this is where the "changed on server" UI comes from):

| object | effect | user-visible |
|---|---|---|
| notebook | conflicting server copy attached, status `InConflict`, local text kept, SQLite untouched (UM:1716-1733) | banner `CONFLICT_RESOLUTION_MESSAGE` = "This notebook could not be saved because changes were made while you were editing. Please copy your work and refresh." with a Refresh button that swaps in the server copy (`app/src/notebooks/notebook.rs:109, 2059, 2114-2135`; `replace_object_with_conflict` UM:1869-1891) |
| workflow | local copy **overwritten** with the server's, revision adopted (UM:1734-1763) | toast "This workflow could not be saved because changes were made while you were editing." (toast_message.rs:74-80) |
| env var collection | overwritten like a workflow (UM:1764-1798) | toast "Environment variables could not be saved because changes were made while you were editing." (81-87) |
| workflow enum | overwritten (UM:1799-1835) | none specific |
| AI execution profile | conflict attached, `InConflict` (UM:1836-1853) | none found |
| AI fact (rule) | nothing done (UM:1854-1863) | toast "Rule could not be saved because changes were made while you were editing." (88-94) |
| folder, preference, MCP server, templatable MCP server, others | nothing done | none |

### 3.8 `RecordObjectAction`

Variables (`mutations/record_object_action.rs:82-88`, schema:3080-3085; object.rs:1150-1158):
`action: "EXECUTED"`, `jsonData: String` (nullable, opaque), `timestamp: Time!` (client clock at
the moment of the action, UM:3967), `uid: ID!`.
Selection: `__typename ... on RecordObjectActionOutput { history { HISTORY } RC } UFE`.

```json
{"data":{"recordObjectAction":{"__typename":"RecordObjectActionOutput",
  "history":{"actions":[{"__typename":"SingleAction","actionType":"EXECUTED",
                         "processedAtTimestamp":"2026-12-20T10:06:00.000003Z",
                         "timestamp":"2026-12-20T10:05:59.120000Z"}],
             "latestProcessedAtTimestamp":"2026-12-20T10:06:00.000003Z",
             "latestTimestamp":"2026-12-20T10:05:59.120000Z",
             "objectType":"Workflow","uid":"Wf00000000000000000001"},
  "responseContext":{"serverVersion":null}}}}
```

Schema nullability (schema:2730-2736): `actions`, `latestProcessedAtTimestamp`, `latestTimestamp`
nullable; `objectType`, `uid` non-null. Client requirements beyond the schema
(`app/src/server/graphql/schema/util.rs:61-91`): `latestProcessedAtTimestamp` must be non-null
(else `Err`), `objectType` must be `Notebook`/`Workflow`/`Folder`/`GenericStringObject` (CO:232-250),
unknown `actions[].__typename` entries are skipped, `actionType` must be `EXECUTED`.
`BundledActions` (schema:686-692) is an optional compaction: `{actionType, count: Int!,
latestProcessedAtTimestamp, latestTimestamp, oldestTimestamp}`.

Outcomes: success -> the pending local action is removed and the object's whole history is
replaced by `history.actions` if the client's latest processed-at is <= the server's
(UM:580-588, 4010-4031). `UserFacingError`/HTTP error -> 4 attempts, then the pending action is
dropped (UM:573-579). No UI either way.

---

## 4. Online-only operations

Common: the client refuses to start one while another is pending on the same object
(`has_pending_online_only_change`, CO:646-651) and none of them is sent for an object that has no
server id yet.

### 4.1 `MoveObject`

Variables (`move_object.rs:40-46`, schema:2669-2674; object.rs:1122-1130):

| field | type | client value |
|---|---|---|
| `newFolderUid` | `ID` | destination folder uid; **null = move to the root of the same drive** (UM:2991-3004) |
| `newOwner` | `Owner!` | the object's current owner (UM:2996-2999, 3042-3046) |
| `objectType` | `ObjectType!` | `Notebook`, `Workflow`, `Folder`, or `GenericStringObject` (env var collections only; other GSO formats hit a `todo!()` panic, CO:252-266, but they do not render in Drive) |
| `uid` | `ID!` | object uid |

Selection: `__typename ... on MoveObjectOutput { success RC META } UFE`.

```json
{"data":{"moveObject":{"__typename":"MoveObjectOutput","success":true,
  "responseContext":{"serverVersion":null},"metadata":{...with new parent...}}}}
```

| server answer | result | client effect |
|---|---|---|
| `MoveObjectOutput` (any `success`) | `Ok(bool)`, value ignored | optimistic move kept and persisted; toast "moved" (UM:2062-2084). **Returned `metadata` is not applied** (object.rs:1135), so the client's `metadataLastUpdatedTs` stays old and the next poll must return the object with the new parent (5.3). |
| `UserFacingError` | `Err(message)` | 4 attempts, then the move is reverted if the metadata ts is unchanged; toast "Failed to move <name>" (UM:2088-2129, toast_message.rs:58-60) |
| HTTP error | `Err` | same |

Client-side validity checks before sending (no folder into itself or a descendant, same owner):
CM:182-235.

### 4.2 `TrashObject`

Variables: `{"input":{"uid":"<22>"}}` (`trash_object.rs:37-40`).
Selection: `__typename ... on TrashObjectOutput { success RC } UFE` (the schema's
`TrashObjectOutput.metadata`, schema:4544-4548, is **not** selected).

```json
{"data":{"trashObject":{"__typename":"TrashObjectOutput","success":true,
  "responseContext":{"serverVersion":null}}}}
```

| server answer | result | client effect |
|---|---|---|
| `TrashObjectOutput` (any `success`) | `Ok(success)`, value ignored | trashed state kept, with a **client-clock** `trashed_ts` set before the request (UM:4197-4226, 4263-4293). Canonical `trashedTs` arrives with the next poll or websocket message. |
| `UserFacingError` or unknown typename | `Ok(false)` - **also treated as success** (object.rs:1032-1036) | object stays trashed locally until a poll says otherwise |
| HTTP error | `Err` | 4 attempts, then un-trashed locally if metadata ts unchanged, toast "Failed to trash <name>" (UM:4297-4334) |

Only the object itself gets a `trashedTs`; descendants are shown as trashed because the client
walks up the parent chain (`app/src/cloud_object/mod.rs:263-292`).

### 4.3 `UntrashObject`

Variables: `{"input":{"uid":"<22>"}}`.
Selection: `__typename ... on UntrashObjectOutput { success RC META } UFE`.

```json
{"data":{"untrashObject":{"__typename":"UntrashObjectOutput","success":true,
  "responseContext":{"serverVersion":null},"metadata":{...,"trashedTs":null,...}}}}
```

`ObjectMetadataUpdateResult` (`crates/cloud_object_client/src/lib.rs:187-191`):
`Success { metadata }` | `Failure`.

| server answer | result | client effect |
|---|---|---|
| output, `success: true` | `Success { metadata }` | returned metadata **replaces** local `currentEditorUid`, `trashedTs`, folder, `creatorUid`, `metadataLastUpdatedTs` unconditionally (UM:4407-4413, 4757-4788; CO:668-677); toast "restored". The client does not clear `trashed_ts` itself: the response must carry `trashedTs: null`, and `parent` decides where the object reappears. |
| output, `success: false`; `UserFacingError`; unknown typename | `Failure` (object.rs:1058-1062), not retried | toast "Failed to restore <name>" (UM:4385-4406, toast_message.rs:64-66) |
| HTTP error | `Err` | 4 attempts, then same toast |

### 4.4 `DeleteObject`

Variables: `{"input":{"uid":"<22>"}}`.
Selection: `__typename ... on DeleteObjectOutput { deletedUids RC success } UFE`.

```json
{"data":{"deleteObject":{"__typename":"DeleteObjectOutput",
  "deletedUids":["Fo00000000000000000001","Nb00000000000000000001"],
  "responseContext":{"serverVersion":null},"success":true}}}
```

`ObjectDeleteResult` (lib.rs:193-196): `Success { deleted_ids }` | `Failure`.

| server answer | result | client effect |
|---|---|---|
| `DeleteObjectOutput` (`success` ignored, object.rs:1078-1084) | `Success { deleted_ids }` | every listed uid that exists locally is removed from memory, its actions and its SQLite row; toast counts the objects actually removed (UM:4539-4549, 4692-4727; toast_message.rs:118-126). Unlisted descendants stay until a poll lists them as deleted. |
| `UserFacingError` / unknown typename | `Failure`, not retried | toast "Failed to delete <name>"; the `pending_delete` bit is **not** reset on this path (UM:4551-4561), so a second delete attempt on that object is refused until restart |
| HTTP error | `Err` | 4 attempts, toast, `pending_delete` reset (UM:4569-4595) |

Callers: Drive trash menu "delete forever" (`app/src/drive/index.rs:3691-3701`) and system
deletes of non-trashed GSOs (e.g. `delete_ai_execution_profile`, UM:3311).

### 4.5 `EmptyTrash`

Variables: `{"input":{"owner":{"uid":"test_user_uid","type":"User"}}}` (`empty_trash.rs:60-63`).
Selection: `__typename ... on EmptyTrashOutput { deletedUids RC success } UFE`.
Response as 4.4 with root field `emptyTrash` / typename `EmptyTrashOutput`.

| server answer | client effect |
|---|---|
| output, >= 1 listed uid existed locally | toast "Trash emptied: N objects deleted forever" (UM:4639-4650, toast_message.rs:127-129) |
| output, none existed locally (e.g. empty list) | toast "No objects in trash to empty" (UM:4628-4638) |
| `UserFacingError` / unknown typename | `Failure` -> toast "Failed to empty trash" |
| HTTP error | 4 attempts, same toast |

The upstream comment at UM:4700-4701 says the real server returns every uid it has marked deleted
for that owner, including earlier ones; the client counts only what it still had.

### 4.6 `GrabNotebookEditAccess` / `GiveUpNotebookEditAccess`

Variables: `{"input":{"uid":"<notebook uid>"}}` (`notebook.rs:17-20`).
Selection (both): `__typename ... on UpdateNotebookEditAccessOutput { accepted META RC } UFE`.

```json
{"data":{"grabNotebookEditAccess":{"__typename":"UpdateNotebookEditAccessOutput",
  "accepted":true,"metadata":{...,"currentEditorUid":"test_user_uid",...},
  "responseContext":{"serverVersion":null}}}}
```

`accepted` is `Boolean!` but never read. The returned metadata replaces local metadata
unconditionally via `store_metadata_update` (UM:4093, 4177).

| op | server answer | client effect |
|---|---|---|
| grab | output | metadata stored. If the grab was not optimistic (taking the lock from another editor) the editor is set to the current user and the view switches to edit mode (UM:4091-4113). |
| grab | `UserFacingError` / HTTP error | 4 attempts. Optimistic grab (nobody else editing): **nothing happens, the user keeps editing** (UM:4131-4133). Non-optimistic: toast "Failed to start editing <name>" (toast_message.rs:95-97). |
| give up | output | metadata stored |
| give up | any error | 4 attempts, logged only (UM:4179-4184) |

The lock is `metadata.currentEditorUid`: equal to the local user uid -> `EditorState::CurrentUser`;
another uid -> "someone else is editing" unless both revision and metadata ts are older than 15
minutes (`app/src/cloud_object/model/view.rs:22, 93-125`). For one user: set
`currentEditorUid = "test_user_uid"` on grab, null on give-up, bump `metadataLastUpdatedTs` both
times; never return a foreign uid. Give-up is only sent when the client believes it holds the
lock (UM:4155-4160).

---

## 5. Revisions and `GetUpdatedCloudObjects`

### 5.1 What a revision is

`Revision(ServerTimestamp)` = a `Time` (CO:268-316). Three independent version timestamps exist
per object, all server-generated, all opaque to the client except for ordering:

| timestamp | wire field | protects | bumped by |
|---|---|---|---|
| revision | `metadata.revisionTs` (+ top-level `revisionTs` in create/update outputs) | content: notebook data/title, workflow data, folder name, GSO model | create, accepted update |
| metadata ts | `metadata.metadataLastUpdatedTs` | `trashedTs`, parent, `currentEditorUid`, `creatorUid` | trash, untrash, move, grab/give-up edit access |
| permissions ts | `permissions.lastUpdatedTs` | owner/guests/link sharing | never, for a single user |
| (actions ts) | `HISTORY.latestProcessedAtTimestamp` | action history | `RecordObjectAction` |

Rules the client relies on:

- Update conflict detection is entirely server-side: the client sends the revision it last saw as
  `revisionTs`; the documented server rule is "if set and not the current revision in storage,
  reject" (`crates/cloud_object_client/src/lib.rs:208-209`; schema:4745-4746 "If unset the update
  is always accepted"). Equality at microsecond precision is the only safe comparison (0.4).
- The client compares revisions itself in exactly one place: clearing a stale conflict when
  `conflict.revision <= current revision` (CM:267-284). New revisions must therefore be strictly
  increasing per object.
- Metadata from a poll is applied only if `new metadataLastUpdatedTs > local`, or `==` during a
  force refresh (CM:599-604). Metadata returned by untrash/grab/give-up is applied unconditionally.
- After create, the client holds exactly the `revisionTs`, `metadataLastUpdatedTs` and
  `permissions.lastUpdatedTs` from the create response and sends them back in the next poll.

### 5.2 Request

Variables (`queries/get_updated_cloud_objects.rs:64-80`, schema:4848-4895; object.rs:713-722):

```json
{"input":{"folders":[U...],"forceRefresh":true,"genericStringObjects":[U...],
          "notebooks":[U...],"workflows":[U...]},
 "requestContext":{...}}
```

All four lists are always present (empty array, never null, on this client). Each `U`
(`UpdatedObjectInput`, built at `app/src/cloud_object/mod.rs:749-765`):

| field | type | client value |
|---|---|---|
| `actionsTs` | `Time` nullable | latest `processedAt` the client has for this object, else null |
| `metadataTs` | `Time` nullable | local `metadataLastUpdatedTs` |
| `permissionsTs` | `Time` nullable | local `permissions.lastUpdatedTs` |
| `revisionTs` | `Time!` | local revision |
| `uid` | `ID!` | server uid |

Only objects that have a server id **and** a revision are listed (same lines); objects still
awaiting their create are not. Objects with unsent edits are listed with their old revision.
There is no global "since" cursor: the input is the client's full version vector.

`forceRefresh` is true when no "next force refresh" time is stored or it has passed; after a
successful forced poll the client schedules the next one 24-36 hours later (CM:37-40, 1801-1820;
UM:689, 1050-1057). So the first poll of a profile is always forced.

### 5.3 Response

Selection: `__typename ... on UpdatedCloudObjectsOutput { actionHistories { HISTORY }
deletedObjectUids { folderUids genericStringObjectUids notebookUids workflowUids } folders { FOLDER
} genericStringObjects { GSO } mcpGallery { GALLERY } notebooks { NOTEBOOK } RC userProfiles {
PROFILE } workflows { WORKFLOW } } UFE`.

Minimal valid "nothing to report":

```json
{"data":{"updatedCloudObjects":{"__typename":"UpdatedCloudObjectsOutput",
  "actionHistories":null,
  "deletedObjectUids":{"folderUids":null,"genericStringObjectUids":null,
                       "notebookUids":null,"workflowUids":null},
  "folders":null,"genericStringObjects":null,"mcpGallery":null,"notebooks":null,
  "responseContext":{"serverVersion":null},"userProfiles":null,"workflows":null}}}
```

Schema (schema:4856-4866, 1295-1300): only `deletedObjectUids` and `responseContext` are non-null;
every list is nullable and null == empty for the client (object.rs:729-895).

How each part is consumed:

| part | client behaviour | ref |
|---|---|---|
| `notebooks`/`workflows`/`folders`/`genericStringObjects` | each element is converted individually; **an element that fails to convert is silently dropped** (bad workflow JSON, bad `aiDocumentId`, unknown guest/space shapes, unknown GSO format, GSO model that does not deserialize) | object.rs:729-833, 1389-1410 |
| known object, no local unsent edits | content and revision overwritten with the server's | generic_cloud_object.rs:158-164 |
| known object with unsent edits or an existing conflict | server copy stored as a conflict; local content kept | generic_cloud_object.rs:153-157 |
| unknown object | created locally | CM:466-478 |
| metadata of each returned object | applied if newer (5.1) | CM:1718-1724 |
| permissions of each returned object | overwritten unconditionally (owner + ts) | CM:1725, 731-748 |
| folders | local open/closed state preserved | UM:786-795 |
| `deletedObjectUids.*` | each uid removed from memory, its actions removed, SQLite row deleted using the list it came in as the object type | UM:797-827, 1182-1219 |
| `userProfiles` | merged into the profile cache (cleared first on a forced poll) | UM:1013-1027 |
| `actionHistories` | per object, replaces the local history if the client's latest processed-at is <= the server's | UM:1031-1035, 4010-4031 |
| `mcpGallery` | emitted to the MCP gallery UI if non-empty | UM:1080-1084 |
| afterwards | sync queue starts dequeuing; first poll emits `InitialLoadCompleted`; `GetCloudEnvironmentsQuery` is sent | UM:1061-1078 |

Trashed objects are ordinary entries with `trashedTs` set; they must keep being returned (the
Trash section is built from local objects with `trashed_ts`, CM:1519-1528). Deleted objects appear
only as uids. Folders are ordinary objects; hierarchy is solely `metadata.parent`.

`PROFILE` (schema:3034-3039): `uid: String!` (a plain string, not `ID`), the rest nullable.
`{"displayName":"<name>","email":"<name>@localhost","photoUrl":null,"uid":"test_user_uid"}` is
optional; null is accepted.

Outcomes: `UserFacingError` / unknown typename / HTTP error -> `Err`, retried per the poll class,
warning in the log, **no UI**, sync queue stays stopped if this was the first poll (UM:751-772).

### 5.4 What the server should return (derived, not stated anywhere upstream)

The real server's selection rule is UNKNOWN (no server source). A rule consistent with every
client code path above:

1. For each uid in the request that the server has: return the full object iff any of
   `revisionTs`, `metadataTs`, `permissionsTs` differs from the stored value (treat a null
   `metadataTs`/`permissionsTs` as different), or `forceRefresh` is true.
2. Return every stored, non-deleted object whose uid is not in the request.
3. For each uid in the request that the server does not have: put it in the matching
   `deletedObjectUids` list (same list the client sent it in).
4. Return an `actionHistories` entry for each object whose latest processed-at differs from
   `actionsTs` (and that has any history).

Why not "always return everything": while a notebook has unsent edits, any returned copy of it
becomes a conflict (generic_cloud_object.rs:153-157) and the notebook view shows the conflict
state once the edit is no longer pending (`app/src/notebooks/active_notebook_data.rs:316`); the
conflict is cleared only by a later accepted update whose new revision is >= the conflict's
(CM:267-284). With a 10-minute poll this is rare but real.

Rule 3 deletes local data: a client that still has objects cached from a different server (or an
emptied server database) loses them on the first poll. Decide deliberately.

---

## 6. Id formats

| id | form | where |
|---|---|---|
| `ClientId` | `Client-` + UUID v4 (hyphenated lowercase), e.g. `Client-6f1c0f5e-1a2b-4c3d-8e9f-000000000001` | ids.rs:15-57 |
| `ServerId` | exactly 22 `char`s (`[char; 22]`) | ids.rs:159-168, 246-257 |
| typed ids (`NotebookId`, `WorkflowId`, `FolderId`, `GenericStringObjectId`) | newtypes over `ServerId`; the "hash" form `Notebook-<uid>`, `Workflow-<uid>`, `Folder-<uid>`, `GenericStringObject-<uid>` is local (SQLite keys, embedded-object references in notebooks), never sent as `uid` | ids.rs:345-432, CO:48-60, `crates/cloud_object_models/src/notebook.rs:36-39` |
| `UserUid` | arbitrary interned string | `crates/warp_server_auth/src/user_uid.rs:9-37` |

Constraints on a server-assigned object uid:

- **Length exactly 22 characters.** `ServerId::from_string_lossy` is used on every uid in every
  response (CO:932, `server_cloud_object.rs:157, 172, 186, 209`, object.rs:1081, 1104): on a length
  mismatch it panics under `debug_assertions` and otherwise keeps the last 22 chars or left-pads
  with `0` (ids.rs:209-231) - the object then has a uid the server does not know.
- **No `-`.** `parse_sqlite_id_to_uid` takes the text after the last `-` of `<Type>-<uid>`
  (ids.rs:194-203; used at UM:1042, 1541).
- Must not start with `Client-` followed by a UUID (would deserialize as a client id, ids.rs:142-157).
- No hashid/prefix parsing beyond that; the charset is otherwise free. Upstream's own test ids are
  `test_uid` + 14 zero-padded digits (ids.rs:267-281). The real server's alphabet is UNKNOWN;
  `[A-Za-z0-9]{22}` satisfies every client check.
- The uid must be unique across all four object kinds: the in-memory map is keyed by bare uid
  (CM:153-162, 318).

Client id -> server id mapping:

| op | how the client matches the response to its local object |
|---|---|
| `CreateNotebook`, `CreateWorkflow`, `CreateFolder` | by request: no client id is sent; the reply to the request is paired with the `ClientId` held in the queue item (object.rs:182, 428, 520) |
| `CreateGenericStringObject` | `clientId` is sent, but the reply is still paired by request (object.rs:372) |
| `BulkCreateObjects` | by the echoed `objects[i].clientId`, parsed with `ClientId::from_hash` (object.rs:289-290) |

After success the sync queue records `client -> server` so queued updates, child creates
(`initialFolderId`) and actions that still reference the client id are rewritten
(SQ:1560-1565, 1945-1953). Consequence: creates are not idempotent across retries; a create whose
response was lost is retried and produces a second object. Only GSO creates carry a client id the
server could deduplicate on (UNKNOWN whether the real server does).

---

## 7. Owner and "my user uid"

- The login-free build installs a placeholder user at start-up:
  `AuthState::initialize` -> `placeholder_user()` -> `User::local($USER)`
  (`crates/warp_server_auth/src/auth_state.rs:117-131, 192-207`), which is `User::test()` with a
  different display name/email (`crates/warp_server_auth/src/user.rs:173-207`). Its
  `local_id` is **`UserUid("test_user_uid")`** (`user_uid.rs:7`). Credentials are
  `Credentials::Test`, so `is_logged_in()` is true (auth_state.rs:68-71, 360-362) and the poll's
  logged-in check passes (UM:677-682).
- Drive loading is started by patch 0007: `AuthManager::start_local_session` emits
  `initiate_data_pollers(false)` once a server is configured
  (`patches/0007-...patch` hunk for `app/src/auth/auth_manager.rs`, lines 40-86 of the patch),
  which starts the poll (UM:298-310).
- The personal drive owner is `Owner::User { user_uid: auth.user_id() }`
  (`app/src/workspaces/user_workspaces/mod.rs:720-735`), i.e. every `owner`/`newOwner` input is
  `{"uid":"test_user_uid","type":"User"}`.
- On the way back, `permissions.space` becomes the owner. With `SharedWithMe` locked off, any
  `type: "User"` owner maps to the Personal space regardless of uid
  (`user_workspaces/mod.rs:739-752`; flag: `crates/warp_features/src/lib.rs:1150`). Returning
  `"test_user_uid"` is still required for consistency: owner equality is checked for folder moves
  (CM:226-228) and decides `MoveObject` vs `Transfer*Owner` (UM:2991).
- `type: "Team"` would put the object in a team space that does not exist: never return it.
- `currentEditorUid` must be `"test_user_uid"` or null (4.6). `creatorUid`/`lastEditorUid`: same
  value or null. `ObjectUpdateSuccess.lastEditorUid` is non-null: use `"test_user_uid"`.
- The uid is a compile-time constant shared by every installation; the server cannot tell
  clients apart by it.

---

## 8. `fake_object_client.rs` as a reference

File: `app/src/server/cloud_objects/fake_object_client.rs`. Its own header says it exists "for
end-to-end tests of cloud preferences sync" and that everything else panics (lines 1-15).

| method | behaviour | ref |
|---|---|---|
| `bulk_create_generic_string_objects` | deserializes each model as a preference (error if not), allocates the next sequential server id (`test_uid00000000000001`, ...), stores it with `revision = now`, `metadata_ts = now`; returns one `CreatedCloudObject` per request **in request order** with the request's client id, a second `now` as revision (not the stored one), `last_editor_uid: None`, `creator_uid: None`, personal permissions. Ignores owner, folder, entrypoint and **uniqueness key** (no conflict detection). | 186-225 |
| `update_generic_string_object` | error if the id is unknown; otherwise replaces the model, **ignores the revision argument** (always accepts), sets `revision = now` and `metadata_ts = now`, returns `Success` with the new revision and no editor | 227-248 |
| `delete_object` | removes the id if present; always `Success { deleted_ids: [id] }`, even for an unknown id | 250-256 |
| `fetch_changed_objects` | ignores the version vector and `force_refresh`; returns **every** stored preference as updated, never anything as deleted; metadata: not trashed, no folder, not welcome, no creator/editor; permissions: current user, no guests, permissions ts = metadata ts | 258-264, 119-160 |
| `fetch_environment_last_task_run_timestamps` | empty map | 266-270 |
| all 22 others (create/update notebook, workflow, folder, single GSO create, edit access, single fetch, transfers, trash, untrash, empty trash, move, record action, leave, guests, link permissions, subscription) | `unimplemented!()` | 280-459 |

So it confirms only: sequential 22-char ids are acceptable, revision is bumped to "now" on every
write, updates to preferences are last-write-wins, delete echoes the id. Trash semantics,
recursive folder delete, empty trash, moves and rejection are **not** encoded there. The other
place upstream expectations are written down is `update_manager_tests.rs` (7507 lines, mockall
`MockObjectClient` with scripted answers) - not read for this document.

---

## 9. Object type inventory

| kind | `objectType` | content on the wire | server must understand it? |
|---|---|---|---|
| notebook | `Notebook` | `title: String`, `data: String` (notebook body as text), `aiDocumentId: String?` | no - opaque. If `aiDocumentId` is returned non-null it must parse as an `AIDocumentId` or the notebook is dropped (`server_cloud_object.rs:187-190`); echo what was sent. `conversationId` is write-only. |
| workflow | `Workflow` | `data: String` = JSON of `Workflow` (`crates/cloud_object_models/src/workflow.rs:12-40`): `{"type":"agent_mode","name":..,"query":..,"arguments":[..]}` or untagged command form `{"name":..,"command":..,"tags":[],"description":..,"arguments":[],...}` | no - opaque, but must round-trip byte-for-byte enough to deserialize |
| folder | `Folder` | `name: String`, `isWarpPack: Boolean!` (return `false`) | name only |
| generic string object | `GenericStringObject` | `format` + `serializedModel: String` | no - opaque |

Generic string object formats. Wire enum values: `generic_string_object.rs:14-40`,
schema:1824-1834. Client mapping CO:846-882; local type tag
`GENERIC_STRING_JSON_<NAME>` (CO:135-210) is SQLite-only.

| wire `format` | client model | `serializedModel` (JSON via `serde_json::to_string`) | `uniquenessKey` on create | revision sent on update | conflict handling | shown in Drive |
|---|---|---|---|---|---|---|
| `JsonPreference` | `Preference` (`crates/cloud_object_models/src/preference.rs:70-79`) | `{"storage_key":"<key>","value":<any JSON>,"platform":"Mac"\|"Linux"\|"Windows"\|"Web"\|"Global"}` | `{"key":"<platform>_<storage_key>","uniquePer":"User"}` e.g. `Global_FontSize` (`app/src/settings/cloud_preferences.rs:71-76`) | **no** (null) | cleared on unique-key conflict | no |
| `JsonEnvVarCollection` | `EnvVarCollection` (`env_vars.rs:113-121`) | `{"title":..,"description":..,"vars":[{"name":..,"value":{"Constant":".."}\|{"Command":{..}}\|{"Secret":{..}},"description":..}]}` | none (`app/src/env_vars/mod.rs:136-138`) | yes | overwritten by server copy | yes |
| `JsonWorkflowEnum` | `WorkflowEnum` (`workflow_enum.rs:14-28`) | `{"name":..,"is_shared":bool,"variants":{"Static":[..]}\|{"Dynamic":".."}}` | none | yes | overwritten | no (referenced from workflows by id) |
| `JsonAIFact` | `AIFact` (`ai_fact.rs:11-49`) - rules/memories | `{"memory":{"name":..,"content":"..","is_autogenerated":false,"suggested_logging_id":null}}` | none (`app/src/ai/facts/mod.rs:61-63`) | yes | none | no |
| `JsonMCPServer` | `MCPServer` (`mcp.rs:42-48`) | struct JSON, see file | none (`app/src/ai/mcp/mod.rs:120-122`) | yes | none | no |
| `JsonTemplatableMCPServer` | `TemplatableMCPServer` (`mcp.rs:133-142`) | struct JSON, see file | `{"key":"templatable_mcp_server_<uuid>","uniquePer":"User"}` (`app/src/ai/mcp/templatable.rs:14, 61-66`) | yes | none | no |
| `JsonAIExecutionProfile` | `AIExecutionProfile` (`ai_execution_profile.rs:353-354`, `#[serde(default)]`) - agent/execution profiles | struct JSON, see file | `{"key":"default","uniquePer":"User"}` **only when `is_default_profile`**, else none (`app/src/ai/execution_profiles/mod.rs:272-280`) | yes | conflict attached; cleared on unique-key conflict | no |
| `JsonCloudEnvironment` | `AmbientAgentEnvironment` | n/a | none | yes | none | feature locked off (`CloudEnvironments`, features lib.rs:1160) |
| `JsonScheduledAmbientAgent` | `ScheduledAmbientAgent` | n/a | none | yes | none | locked off (`ScheduledAmbientAgents`, 1158) |
| (none) | `CloudAgentConfig` | never sent: mapping is `unreachable!()` (CO:877-879), create refused (SQ:1306-1309) | | | | |

There is no separate "prompt" object type: prompts / agent-mode workflows are `Workflow` objects
whose JSON has `"type":"agent_mode"` (workflow.rs:17-25). Synced settings are `JsonPreference`,
one object per setting key.

A `format` string the client does not know deserializes to `Unknown` and the object is skipped
(object.rs:826-830); the server should store and return whatever format string it was given.

Uniqueness semantics the server must provide (CO:148-162 "The server enforces that no two generic
string objects have the same key"; `UniquePer::User` is the only scope):

- On `CreateGenericStringObject` / `BulkCreateObjects`, if an existing object of that user has the
  same `uniquenessKey.key`, answer `UserFacingError` with
  `error.__typename = "GenericStringObjectUniqueKeyConflict"`.
- The three key families (`<Platform>_<key>`, `templatable_mcp_server_<uuid>`, `default`) do not
  collide with each other, so scoping the key per format or globally per user gives the same
  result for this client. Which one the real server uses is UNKNOWN.
- Why it matters: two windows/machines both creating the default execution profile, or both
  uploading local settings on first sync; the loser deletes its local copy and adopts the
  server's on the next poll.
- The key is sent only on create; it is not part of any response and never sent again.

---

## 1.20 Appendix: `GetCloudEnvironmentsQuery`

Sent with only `requestContext` after every successful poll (UM:1078, 1121-1140; object.rs:1357-1384).
Definition: `crates/graphql/src/api/queries/get_cloud_environments.rs:7-121`. Selection
(RECONSTRUCTED; note the union lists the error first and the output selects its own
`__typename` as a field):

```
getCloudEnvironments(requestContext: $requestContext) {
  __typename
  UFE
  ... on GetCloudEnvironmentsOutput {
    __typename
    cloudEnvironments { config { setupCommands name githubRepos { repo owner } dockerImage }
                        lastEditor { uid photoUrl email displayName }
                        creator { uid email photoUrl displayName }
                        lastTaskCreated { createdAt } lastUpdated uid scope { type uid } }
    responseContext { serverVersion } } }
```

Minimal answer:
`{"data":{"getCloudEnvironments":{"__typename":"GetCloudEnvironmentsOutput","cloudEnvironments":[],"responseContext":{"serverVersion":null}}}}`.
Any failure: one warning in the log, nothing else (UM:1134-1136).

## 1.2 Appendix: `GetCloudObject`

Variables: `{"input":{"uid":"<22>"}}` (`queries/get_cloud_object.rs:41-44`).
Selection (RECONSTRUCTED): `__typename ... on CloudObjectOutput { object { __typename ... on
AIConversation { <large selection, crates/graphql/src/api/ai.rs:216-228> } ... on
FolderWithDescendants { descendants { __typename ... on AIConversation {..} ... on Folder { FOLDER
} ... on GenericStringObject { GSO } ... on Notebook { NOTEBOOK } ... on Workflow { WORKFLOW } }
folder { FOLDER } } ... on GenericStringObject { GSO } ... on Notebook { NOTEBOOK } ... on Workflow
{ WORKFLOW } } actionHistories { HISTORY } RC } UFE`.

```json
{"data":{"cloudObject":{"__typename":"CloudObjectOutput",
  "object":{"__typename":"Notebook","data":"# body","title":"My notebook","aiDocumentId":null,
            "metadata":{...},"permissions":{...}},
  "actionHistories":null,"responseContext":{"serverVersion":null}}}}
```

A folder is returned as `{"__typename":"FolderWithDescendants","descendants":[{"__typename":
"Workflow",...}],"folder":{FOLDER value}}` - the typename is `FolderWithDescendants`, not
`Folder` (schema:835, 1602-1605; `descendants` is `[CloudObject!]!`).

| server answer | client effect |
|---|---|
| output | object and each convertible descendant upserted (5.3 rules; `ForceOverwrite` additionally replaces local content with the server copy even if there were local edits); action histories merged (UM:1486-1548). Descendants that fail to convert are skipped; a main object that fails (unknown typename, `AIConversation`, unknown GSO format) is an `Err` (object.rs:933, 943-950). |
| `UserFacingError` (e.g. not found) / HTTP error | `Err`, **no retry**, `report_error!`, nothing is upserted and the completion channel is dropped (UM:1549). What the opening view then shows: UNKNOWN 9. |

---

## 10. UNKNOWN list

Phrased as experiments against a running client. Items marked **ANSWERED (Task 3)** were settled
by the first run against the real terminal; details and evidence are in the "Findings from the first
Drive run (Task 3)" section of `docs/superpowers/plans/2026-12-20-drive-store.md`.

1. **Chrono output format.** Does the client send `revisionTs` as `2026-12-20T10:00:00.000001Z`
   (6 digits, `Z`) or another RFC 3339 spelling (`+00:00`, 9 digits, no fraction when zero)?
   Capture one `UpdateNotebook` body. The server should parse RFC 3339 generally and compare
   instants, not strings.
   **ANSWERED (Task 3):** every captured value (36) was `...:SS.ffffffZ`, an exact echo of what the
   server sent. chrono's serde writes `SecondsFormat::AutoSi` with `Z` (0, 3, 6 or 9 fraction
   digits), so trailing-zero microseconds come back shorter; parse generally, as said.
2. **Missing nullable keys.** Does cynic accept a response that omits a nullable selected field
   (e.g. no `trashedTs` key) instead of sending `null`? (graphql-notes.md C.5 experiment; same
   answer applies here.) Until tested, always send the key.
   **ANSWERED (Task 3): no.** A poll answer with its null keys removed fails to decode
   (`missing field `folderUids``) and the poll is retried until exhausted. Always send every key.
3. **Unknown error typename.** Does
   `"error":{"__typename":"LocalServerError","message":"x"}` decode via the fallback
   `UserFacingErrorFallback` and show "x" in the create-denied toast, or fail the whole response?
   Test with a `CreateFolder` answer. If it fails, use one of the message-only known typenames.
4. **Real selection rule of `updatedCloudObjects`.** Unknowable from the client; the rule in 5.4
   is a design. Experiment for our server: with two clients, edit a notebook on A, poll on B while
   B has an unsent edit of the same notebook - is the conflict banner shown and does Refresh
   recover?
5. **What `forceRefresh` means server-side** beyond "return everything". Experiment: answer a
   forced poll with only changed objects and check nothing is lost (the client code never deletes
   on omission, so this should be safe).
6. **Unique-key scope and lifetime.** Does the real server scope keys per format, and does a
   trashed or deleted object still hold its key? Experiment for our server: delete the default
   execution profile locally and restart - does the client re-create it and is that accepted?
   **DECIDED (Task 4):** keys are global (not per format); a trashed object keeps its key, a
   deleted one frees it (`trashed_object_keeps_it`, `deleted_object_frees_its_uniqueness_key`).
7. **Create idempotency.** Does the client ever end up with duplicate notebooks/folders after a
   lost create response (drop the first `CreateNotebook` response in a proxy, let the retry
   through)? If yes, the server needs a dedup heuristic for creates without a client id.
8. **Untrash into a deleted or trashed parent.** What parent does the real server return? The
   client simply applies `metadata.parent`. Experiment: trash a folder's child, then the folder,
   untrash the child, and decide the server rule (suggest: move to drive root if the parent is
   trashed or gone).
   **DECIDED (Task 4):** an object whose parent is gone, or whose parent or any ancestor is
   trashed, is restored to the drive root; otherwise it keeps its parent.
9. **`GetCloudObject` not found.** What does a notebook/workflow pane show when the fetch fails
   (blank pane, spinner, error)? Open a Drive link / session-restored pane for a uid the server
   does not have.
10. **Delete of a non-empty folder.** Confirm the client sends `DeleteObject` only for the folder
    and relies on `deletedUids` for the children (code says so: UM:4692-4707); check that children
    not listed linger in the Trash until the next poll.
11. **`TrashObject` on a folder: do children need their own `trashedTs`?** Code says no (ancestor
    walk). Check that a child of a trashed folder cannot be opened/edited and that untrashing the
    folder restores it without per-child changes.
12. **Edit-lock traffic for a single user.** How often are `GrabNotebookEditAccess` /
    `GiveUpNotebookEditAccess` sent (on every focus change? once per open?), and does a 404 on
    them have any visible effect beyond log lines? (Code: optimistic grab failure is silent.)
    **ANSWERED (Task 3):** one `GrabNotebookEditAccess` per notebook pane restored in editing mode
    at start; none on create or on re-focusing an open notebook; on 404 three retries (0.5, 1,
    2 s), then "Edit access still granted on client", nothing visible. `GiveUp` not observed.
   **Task 4:** answered, the grab is sent once and not retried. `GiveUp` is sent on leaving
   editing mode and on trashing an edited notebook, concurrently with `TrashObject` (plan
   finding 14: a give-up answered first un-trashes the notebook in the terminal until the next
   poll or live update).
13. **Which object kinds send `RecordObjectAction`** besides workflows (notebooks opened? env vars
    invoked?), and what the history drives in the UI (sort order, "last used"). Run each kind once
    and watch the stub log.
14. **Is settings sync on by default in this build**, i.e. does a fresh profile immediately send
    `BulkCreateObjects` with dozens of `JsonPreference` objects after the first poll? Watch the
    first minute after the first successful poll.
    **ANSWERED (Task 3):** settings sync stays off, but the privacy settings sync creates four
    `JsonPreference` objects in two `BulkCreateObjects` (`TelemetryEnabled`,
    `CrashReportingEnabled`, `CloudConversationStorageEnabled`; then `CustomSecretRegexList`),
    keys `Global_<name>`, unique per `User`. Nothing else.
15. **Start-up race.** If the server is not up when the terminal starts, the 4 poll attempts are
    over in about 15 s and the next is 10 minutes away. Does a network-status change or anything
    else restart polling earlier (UM:733-748 suggests only offline->online)? Start the terminal
    first, the server 30 s later.
16. **Websocket absence.** With `GetWarpDriveUpdates` unanswered, the client retries the
    subscription (5 tries, 10-40 s apart, `retry_strategies.rs:41-45`). Does anything in the Drive
    UI degrade, or is the only cost that changes from a second window arrive at the next poll?
17. **Sequential or random uids.** Any hidden assumption about uid shape elsewhere in the UI
    (sorting, links)? Use `[A-Za-z0-9]{22}` random ids and exercise embed-in-notebook and
    "copy link" (link menu items are removed by patch 0007 for objects; verify).
18. **`update_manager_tests.rs`** was not read; it may pin further expectations (e.g. ordering of
    events after a rejected update). Worth a targeted read before writing the server tests.
