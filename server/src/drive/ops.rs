//! One handler per Drive GraphQL operation: variables in, the complete response body out
//! (docs/research/drive-object-operations.md §1-§5, drive-sync-notes.md §2-§3).
//!
//! Object content is opaque here and never logged; error reasons name fields, never values.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::wire::{
    action_history_json, metadata_json, not_available_error, not_found_error, object_json,
    response_context, typed_object_json, unique_key_conflict_error, user_facing_error,
    LOCAL_USER_UID,
};
use super::{
    ActionHistory, Change, DriveError, DriveStore, Mutation, NewObject, ObjectKind, StoredObject,
    Timestamp, UpdateOutcome,
};

#[derive(Debug)]
pub enum OpError {
    /// The variables lack a required field or have one of the wrong type. The text
    /// names the field only.
    BadVariables(String),
    Storage(DriveError),
}

impl From<DriveError> for OpError {
    fn from(err: DriveError) -> OpError {
        OpError::Storage(err)
    }
}

/// A Drive operation's answer: the complete response body, and the changes it
/// committed to the store (empty for reads and refusals), in commit order, for
/// the live-update subscription to publish.
pub struct Answer {
    pub body: Value,
    pub changes: Vec<Change>,
}

impl From<Value> for Answer {
    /// An answer that changed nothing.
    fn from(body: Value) -> Answer {
        Answer {
            body,
            changes: Vec::new(),
        }
    }
}

type OpResult = Result<Answer, OpError>;
type BodyResult = Result<Value, OpError>;

/// Answers `operation` if it is a Drive operation; `None` otherwise.
pub async fn handle(store: &DriveStore, operation: &str, variables: &Value) -> Option<OpResult> {
    let input = &variables["input"];
    let read = |body: BodyResult| body.map(Answer::from);
    Some(match operation {
        "GetUpdatedCloudObjects" => read(updated_cloud_objects(store, input).await),
        "GetCloudObject" => read(cloud_object(store, input).await),
        "CreateNotebook" => create_notebook(store, input).await,
        "UpdateNotebook" => update_notebook(store, input).await,
        "CreateWorkflow" => create_workflow(store, input).await,
        "UpdateWorkflow" => update_workflow(store, input).await,
        "CreateFolder" => create_folder(store, input).await,
        "UpdateFolder" => update_folder(store, input).await,
        "CreateGenericStringObject" => create_generic_string_object(store, input).await,
        "UpdateGenericStringObject" => update_generic_string_object(store, input).await,
        "BulkCreateObjects" => bulk_create_objects(store, input).await,
        "MoveObject" => move_object(store, input).await,
        "TrashObject" => trash_object(store, input).await,
        "UntrashObject" => untrash_object(store, input).await,
        "DeleteObject" => delete_object(store, input).await,
        "EmptyTrash" => empty_trash(store, input).await,
        "GrabNotebookEditAccess" => edit_access(store, input, "grabNotebookEditAccess", true).await,
        "GiveUpNotebookEditAccess" => {
            edit_access(store, input, "giveUpNotebookEditAccess", false).await
        }
        "RecordObjectAction" => record_object_action(store, input).await,
        "GetCloudEnvironmentsQuery" => Ok(cloud_environments().into()),
        "GetWorkspacesMetadataForUser" => Ok(workspaces_metadata().into()),
        _ => match SHARING.iter().find(|(op, _)| *op == operation) {
            // sync §9: each of these decodes a UserFacingError as a failure and shows its message.
            Some((_, root)) => Ok(data(root, not_available_error()).into()),
            None => return None,
        },
    })
}

/// The operations that involve other people, and their root fields: refused (sync §9).
const SHARING: [(&str, &str); 9] = [
    ("AddObjectGuests", "addObjectGuests"),
    ("UpdateObjectGuests", "updateObjectGuests"),
    ("RemoveObjectGuest", "removeObjectGuest"),
    ("SetObjectLinkPermissions", "setObjectLinkPermissions"),
    ("RemoveObjectLinkPermissions", "removeObjectLinkPermissions"),
    ("LeaveObject", "leaveObject"),
    ("TransferNotebookOwner", "transferNotebookOwner"),
    ("TransferWorkflowOwner", "transferWorkflowOwner"),
    (
        "TransferGenericStringObjectOwner",
        "transferGenericStringObjectOwner",
    ),
];

/// A mutation's answer: `value` under `root`, with the changes behind it.
fn answer(root: &str, value: Value, changes: Vec<Change>) -> OpResult {
    Ok(Answer {
        body: data(root, value),
        changes,
    })
}

fn data(root: &str, value: Value) -> Value {
    json!({"data": {root: value}})
}

// ---------------------------------------------------------------- variables

fn bad(reason: String) -> OpError {
    OpError::BadVariables(reason)
}

fn required_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, OpError> {
    input
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| bad(format!("{key} must be a string")))
}

fn optional_str(input: &Value, key: &str) -> Result<Option<String>, OpError> {
    match input.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(bad(format!("{key} must be a string or null"))),
    }
}

/// The revision an update was based on. A set value that does not parse is still a
/// set value: it can equal no stored revision, so the update is rejected, not applied.
fn expected_revision(input: &Value) -> Result<Option<Timestamp>, OpError> {
    Ok(optional_str(input, "revisionTs")?
        .map(|text| Timestamp::parse_wire(&text).unwrap_or(Timestamp(i64::MIN))))
}

/// A timestamp from a version vector; null and unparseable both mean "matches nothing".
fn version(entry: &Value, key: &str) -> Option<Timestamp> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .and_then(Timestamp::parse_wire)
}

/// False when `owner` names anything but the local user's personal drive.
fn owner_is_personal(input: &Value) -> bool {
    match input.get("owner").and_then(|owner| owner.get("type")) {
        None | Some(Value::Null) => true,
        Some(kind) => kind == "User",
    }
}

// ---------------------------------------------------------------- GetUpdatedCloudObjects

/// The input lists and the matching `deletedObjectUids` keys, in `ObjectKind` order of `list_of`.
const LISTS: [(&str, &str); 4] = [
    ("folders", "folderUids"),
    ("genericStringObjects", "genericStringObjectUids"),
    ("notebooks", "notebookUids"),
    ("workflows", "workflowUids"),
];

fn list_of(kind: ObjectKind) -> usize {
    match kind {
        ObjectKind::Folder => 0,
        ObjectKind::GenericStringObject => 1,
        ObjectKind::Notebook => 2,
        ObjectKind::Workflow => 3,
    }
}

/// What the terminal holds of one object.
struct Held {
    list: usize,
    revision: Option<Timestamp>,
    metadata: Option<Timestamp>,
    actions: Option<Timestamp>,
}

fn null_if_empty(items: Vec<Value>) -> Value {
    if items.is_empty() {
        Value::Null
    } else {
        Value::Array(items)
    }
}

/// ops §5.4 rules 1, 2 and 4. Rule 3 is replaced: a listed uid the store does not have
/// is reported deleted only if it has a tombstone, in the list it was sent in.
async fn updated_cloud_objects(store: &DriveStore, input: &Value) -> BodyResult {
    let force = match input.get("forceRefresh") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(force)) => *force,
        Some(_) => return Err(bad("forceRefresh must be a boolean".into())),
    };
    let mut order: Vec<String> = Vec::new();
    let mut held: HashMap<String, Held> = HashMap::new();
    for (list, (name, _)) in LISTS.iter().enumerate() {
        let entries = match input.get(*name) {
            None | Some(Value::Null) => continue,
            Some(Value::Array(entries)) => entries,
            Some(_) => return Err(bad(format!("{name} must be a list"))),
        };
        for entry in entries {
            let uid = required_str(entry, "uid")
                .map_err(|_| bad(format!("{name}[].uid must be a string")))?;
            let state = Held {
                list,
                revision: version(entry, "revisionTs"),
                metadata: version(entry, "metadataTs"),
                actions: version(entry, "actionsTs"),
            };
            if held.insert(uid.to_owned(), state).is_none() {
                order.push(uid.to_owned());
            }
        }
    }

    let objects = store.all().await?;
    let histories: HashMap<String, ActionHistory> = store
        .action_histories(objects.iter().map(|o| o.uid.clone()).collect())
        .await?
        .into_iter()
        .map(|history| (history.uid.clone(), history))
        .collect();
    let mut lists: [Vec<Value>; 4] = Default::default();
    let mut action_histories = Vec::new();
    for object in &objects {
        let state = held.get(&object.uid);
        let changed = match state {
            None => true,
            // Not `permissionsTs`: permissions never change on this server apart from
            // the metadata timestamp, and the terminal lists objects it created in an
            // earlier session with a null one (Task 3 finding 9).
            Some(state) => {
                state.revision != Some(object.revision)
                    || state.metadata != Some(object.metadata_ts)
            }
        };
        if force || changed {
            lists[list_of(object.kind)].push(object_json(object));
        }
        if let Some(history) = histories.get(&object.uid) {
            let latest = history.actions.iter().map(|a| a.processed_ts).max();
            if latest != state.and_then(|s| s.actions) {
                action_histories.extend(action_history_json(history));
            }
        }
    }

    let stored: HashSet<&str> = objects.iter().map(|o| o.uid.as_str()).collect();
    let unknown: Vec<String> = order
        .into_iter()
        .filter(|uid| !stored.contains(uid.as_str()))
        .collect();
    let tombstoned = store.tombstoned(unknown.clone()).await?;
    let mut deleted: [Vec<Value>; 4] = Default::default();
    for uid in unknown.into_iter().filter(|uid| tombstoned.contains(uid)) {
        let list = held[&uid].list;
        deleted[list].push(Value::String(uid));
    }

    let mut deleted_uids = Map::new();
    for ((_, key), uids) in LISTS.iter().zip(deleted) {
        deleted_uids.insert((*key).to_owned(), null_if_empty(uids));
    }
    let [folders, generic_string_objects, notebooks, workflows] = lists;
    Ok(data(
        "updatedCloudObjects",
        json!({
            "__typename": "UpdatedCloudObjectsOutput",
            "actionHistories": null_if_empty(action_histories),
            "deletedObjectUids": deleted_uids,
            "folders": null_if_empty(folders),
            "genericStringObjects": null_if_empty(generic_string_objects),
            "mcpGallery": null,
            "notebooks": null_if_empty(notebooks),
            "responseContext": response_context(),
            "userProfiles": null,
            "workflows": null_if_empty(workflows),
        }),
    ))
}

// ---------------------------------------------------------------- GetCloudObject

/// ops §1.2: a folder comes back as `FolderWithDescendants` with everything below it.
async fn cloud_object(store: &DriveStore, input: &Value) -> BodyResult {
    let uid = required_str(input, "uid")?;
    let Some(object) = store.get(uid).await? else {
        return Ok(data(
            "cloudObject",
            not_found_error("This object does not exist on this server."),
        ));
    };
    let mut uids = vec![object.uid.clone()];
    let value = if object.kind == ObjectKind::Folder {
        let descendants = descendants_of(&object.uid, store.all().await?);
        uids.extend(descendants.iter().map(|o| o.uid.clone()));
        json!({
            "__typename": "FolderWithDescendants",
            "descendants": descendants.iter().map(typed_object_json).collect::<Vec<_>>(),
            "folder": object_json(&object),
        })
    } else {
        typed_object_json(&object)
    };
    let histories: Vec<Value> = store
        .action_histories(uids)
        .await?
        .iter()
        .filter_map(action_history_json)
        .collect();
    Ok(data(
        "cloudObject",
        json!({
            "__typename": "CloudObjectOutput",
            "actionHistories": null_if_empty(histories),
            "object": value,
            "responseContext": response_context(),
        }),
    ))
}

/// Every object below `folder`, at any depth, in store order.
fn descendants_of(folder: &str, objects: Vec<StoredObject>) -> Vec<StoredObject> {
    let mut inside: HashSet<String> = HashSet::from([folder.to_owned()]);
    // Parents are created before their children, but a move can reorder them: repeat until stable.
    loop {
        let before = inside.len();
        for object in &objects {
            if object.parent.as_ref().is_some_and(|p| inside.contains(p)) {
                inside.insert(object.uid.clone());
            }
        }
        if inside.len() == before {
            break;
        }
    }
    objects
        .into_iter()
        .filter(|o| o.uid != folder && inside.contains(&o.uid))
        .collect()
}

// ---------------------------------------------------------------- creates

/// Creates `objects` in one transaction. `Ok(Err(answer))` is a refusal the terminal
/// is told about as the operation's result.
async fn create_all(
    store: &DriveStore,
    objects: Vec<NewObject>,
) -> Result<Result<Mutation<Vec<StoredObject>>, Value>, OpError> {
    match store.insert_all(objects).await {
        Ok(created) => Ok(Ok(created)),
        Err(DriveError::InvalidParent) => Ok(Err(not_found_error(
            "The folder for this object does not exist on this server.",
        ))),
        Err(DriveError::UniqueKeyConflict) => Ok(Err(unique_key_conflict_error())),
        Err(err) => Err(OpError::Storage(err)),
    }
}

/// Creates one object and answers under `root` with `output(object)`, or with the refusal.
async fn create_one(
    store: &DriveStore,
    root: &str,
    new: NewObject,
    output: impl FnOnce(&StoredObject) -> Value,
) -> OpResult {
    match create_all(store, vec![new]).await? {
        Ok(Mutation { result, changes }) => answer(root, output(&result[0]), changes),
        Err(refusal) => answer(root, refusal, vec![]),
    }
}

async fn create_notebook(store: &DriveStore, input: &Value) -> OpResult {
    let mut new = NewObject::new(ObjectKind::Notebook, required_str(input, "data")?);
    new.title = optional_str(input, "title")?;
    new.ai_document_id = optional_str(input, "aiDocumentId")?;
    new.parent = optional_str(input, "initialFolderId")?;
    if !owner_is_personal(input) {
        return answer("createNotebook", not_available_error(), vec![]);
    }
    // A terminal that creates a notebook in its pane marks itself as the editor
    // without a grab (update_manager.rs `create_object`; a grab needs a server
    // id) and sends a give-up when the pane closes, so that create counts one
    // hold (see `edit_access`). Its answer names the editor, as stored. The push
    // says "no editor", like a grab that pushes nothing: other terminals must see
    // the notebook, but not believe they hold it. That push is the content as
    // created; later content changes wait for the release (`http::is_pushed`).
    new.held_by_creator = opens_a_pane(input, new.ai_document_id.is_some())?;
    let mut created = create_one(store, "createNotebook", new, |notebook| {
        json!({
            "__typename": "CreateNotebookOutput",
            "notebook": object_json(notebook),
            "responseContext": response_context(),
            "revisionTs": notebook.revision.to_wire(),
        })
    })
    .await?;
    for change in &mut created.changes {
        if let Change::Content(object) = change {
            object.current_editor = false;
        }
    }
    Ok(created)
}

/// Whether a `CreateNotebook` comes from the notebook pane, whose close gives the
/// notebook up again. An allowlist: the pane's creates (notebook.rs, the first
/// save of a new notebook and "copy to personal") send `Unknown` and no
/// `aiDocumentId`. Not the import (`ImportModal`, drive/import/queue.rs), not an
/// agent's plan document (`Unknown` with an `aiDocumentId`,
/// ai_document_model.rs), not drivecheck or other tools (`DriveIndex`, which the
/// terminal sends for no notebook create): nothing gives those up, so a hold
/// would hold back their content pushes until every connection closed.
fn opens_a_pane(input: &Value, has_ai_document: bool) -> Result<bool, OpError> {
    Ok(optional_str(input, "entrypoint")?.as_deref() == Some("Unknown") && !has_ai_document)
}

async fn create_workflow(store: &DriveStore, input: &Value) -> OpResult {
    let mut new = NewObject::new(ObjectKind::Workflow, required_str(input, "data")?);
    new.parent = optional_str(input, "initialFolderId")?;
    if !owner_is_personal(input) {
        return answer("createWorkflow", not_available_error(), vec![]);
    }
    create_one(store, "createWorkflow", new, |workflow| {
        json!({
            "__typename": "CreateWorkflowOutput",
            "responseContext": response_context(),
            "revisionTs": workflow.revision.to_wire(),
            "workflow": object_json(workflow),
        })
    })
    .await
}

/// ops §3.1: `CreateFolderOutput` has no top-level `revisionTs`.
async fn create_folder(store: &DriveStore, input: &Value) -> OpResult {
    let mut new = NewObject::new(ObjectKind::Folder, "");
    new.title = Some(required_str(input, "name")?.to_owned());
    new.parent = optional_str(input, "initialFolderId")?;
    if !owner_is_personal(input) {
        return answer("createFolder", not_available_error(), vec![]);
    }
    create_one(store, "createFolder", new, |folder| {
        json!({
            "__typename": "CreateFolderOutput",
            "folder": object_json(folder),
            "responseContext": response_context(),
        })
    })
    .await
}

/// A `GenericStringObjectInput` (ops §3.6) and its client id.
fn generic_string_object(input: &Value) -> Result<(String, NewObject), OpError> {
    let client_id = required_str(input, "clientId")?.to_owned();
    let mut new = NewObject::new(
        ObjectKind::GenericStringObject,
        required_str(input, "serializedModel")?,
    );
    new.format = Some(required_str(input, "format")?.to_owned());
    new.parent = optional_str(input, "initialFolderId")?;
    new.uniqueness_key = match input.get("uniquenessKey") {
        None | Some(Value::Null) => None,
        Some(key) => Some(
            required_str(key, "key")
                .map_err(|_| bad("uniquenessKey.key must be a string".into()))?
                .to_owned(),
        ),
    };
    new.client_id = Some(client_id.clone());
    Ok((client_id, new))
}

/// One `CreateGenericStringObjectOutput`, also an element of the bulk answer.
/// ops §3.1: the bulk revision is read from the object's metadata; both are the same.
fn created_generic_string_object(client_id: &str, object: &StoredObject) -> Value {
    json!({
        "__typename": "CreateGenericStringObjectOutput",
        "clientId": client_id,
        "genericStringObject": object_json(object),
        "responseContext": response_context(),
        "revisionTs": object.revision.to_wire(),
    })
}

async fn create_generic_string_object(store: &DriveStore, input: &Value) -> OpResult {
    let object = input
        .get("genericStringObject")
        .ok_or_else(|| bad("genericStringObject is missing".into()))?;
    let (client_id, new) = generic_string_object(object)?;
    if !owner_is_personal(input) {
        return answer("createGenericStringObject", not_available_error(), vec![]);
    }
    create_one(store, "createGenericStringObject", new, |object| {
        created_generic_string_object(&client_id, object)
    })
    .await
}

/// ops §3.6: all or nothing; every client id is echoed exactly, in request order.
async fn bulk_create_objects(store: &DriveStore, input: &Value) -> OpResult {
    let batch = match input.get("genericStringObjects") {
        Some(batch @ Value::Object(_)) => batch,
        _ => return Err(bad("genericStringObjects must be an object".into())),
    };
    let entries = batch
        .get("objects")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("genericStringObjects.objects must be a list".into()))?;
    let parsed = entries
        .iter()
        .map(generic_string_object)
        .collect::<Result<Vec<_>, _>>()?;
    if !owner_is_personal(batch) {
        return answer("bulkCreateObjects", not_available_error(), vec![]);
    }
    let (client_ids, objects): (Vec<String>, Vec<NewObject>) = parsed.into_iter().unzip();
    match create_all(store, objects).await? {
        Ok(Mutation {
            result: created,
            changes,
        }) => {
            let objects: Vec<Value> = client_ids
                .iter()
                .zip(&created)
                .map(|(client_id, object)| {
                    let mut entry = created_generic_string_object(client_id, object);
                    entry.as_object_mut().map(|e| e.remove("__typename"));
                    entry
                })
                .collect();
            let output = json!({
                "__typename": "BulkCreateObjectsOutput",
                "genericStringObjects": {"objects": objects},
                "responseContext": response_context(),
            });
            answer("bulkCreateObjects", output, changes)
        }
        Err(refusal) => answer("bulkCreateObjects", refusal, vec![]),
    }
}

// ---------------------------------------------------------------- updates

fn update_success(object: &StoredObject) -> Value {
    json!({
        "__typename": "ObjectUpdateSuccess",
        "lastEditorUid": LOCAL_USER_UID,
        "revisionTs": object.revision.to_wire(),
    })
}

/// The answer of a revision-checked update (ops §3.3, §3.4, §3.6, §3.7).
fn update_answer(
    outcome: &UpdateOutcome,
    output: &str,
    rejected: &str,
    conflicting: &str,
    missing: &str,
) -> Value {
    let update = match outcome {
        UpdateOutcome::Updated(object) => update_success(object),
        UpdateOutcome::Rejected(object) => json!({
            "__typename": rejected,
            conflicting: object_json(object),
            "revisionTs": object.revision.to_wire(),
        }),
        UpdateOutcome::NotFound => return not_found_error(missing),
    };
    json!({"__typename": output, "responseContext": response_context(), "update": update})
}

async fn update_notebook(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let data_text = required_str(input, "data")?.to_owned();
    let title = optional_str(input, "title")?;
    let expected = expected_revision(input)?;
    let outcome = store
        .update_content(uid, ObjectKind::Notebook, expected, title, data_text)
        .await?;
    let output = update_answer(
        &outcome.result,
        "UpdateNotebookOutput",
        "NotebookUpdateRejected",
        "conflictingNotebook",
        "This notebook does not exist on this server.",
    );
    answer("updateNotebook", output, outcome.changes)
}

async fn update_workflow(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let data_text = required_str(input, "data")?.to_owned();
    let expected = expected_revision(input)?;
    let outcome = store
        .update_content(uid, ObjectKind::Workflow, expected, None, data_text)
        .await?;
    let output = update_answer(
        &outcome.result,
        "UpdateWorkflowOutput",
        "WorkflowUpdateRejected",
        "conflictingWorkflow",
        "This workflow does not exist on this server.",
    );
    answer("updateWorkflow", output, outcome.changes)
}

async fn update_generic_string_object(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let model = required_str(input, "serializedModel")?.to_owned();
    let expected = expected_revision(input)?;
    let outcome = store
        .update_content(uid, ObjectKind::GenericStringObject, expected, None, model)
        .await?;
    let output = update_answer(
        &outcome.result,
        "UpdateGenericStringObjectOutput",
        "GenericStringObjectUpdateRejected",
        "conflictingGenericStringObject",
        "This object does not exist on this server.",
    );
    answer("updateGenericStringObject", output, outcome.changes)
}

/// ops §3.5: a rename carries no revision (last write wins) and `update` is a plain
/// `ObjectUpdateSuccess` without `__typename`.
async fn update_folder(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let name = required_str(input, "name")?.to_owned();
    let outcome = store
        .update_content(uid, ObjectKind::Folder, None, Some(name), String::new())
        .await?;
    let output = match &outcome.result {
        UpdateOutcome::Updated(folder) => json!({
            "__typename": "UpdateFolderOutput",
            "responseContext": response_context(),
            "update": {"lastEditorUid": LOCAL_USER_UID, "revisionTs": folder.revision.to_wire()},
        }),
        UpdateOutcome::NotFound => not_found_error("This folder does not exist on this server."),
        UpdateOutcome::Rejected(_) => {
            return Err(OpError::Storage(DriveError::Storage(
                "an update without a revision was rejected".into(),
            )))
        }
    };
    answer("updateFolder", output, outcome.changes)
}

// ---------------------------------------------------------------- online-only operations (ops §4)

/// The `uid` of an `{"input": {"uid": ...}}` operation.
fn uid_input(input: &Value) -> Result<&str, OpError> {
    required_str(input, "uid")
}

/// ops §4.1. The terminal does not apply the returned metadata; the next poll
/// returns the object with its new parent.
async fn move_object(store: &DriveStore, input: &Value) -> OpResult {
    const ROOT: &str = "moveObject";
    let uid = uid_input(input)?;
    let folder = optional_str(input, "newFolderUid")?;
    let owner = input
        .get("newOwner")
        .ok_or_else(|| bad("newOwner is missing".into()))?;
    if owner.get("type").and_then(Value::as_str) != Some("User") {
        return answer(ROOT, not_available_error(), vec![]);
    }
    let refusal = match store.move_to(uid, folder).await {
        Ok(Mutation { result, changes }) => {
            let output = json!({
                "__typename": "MoveObjectOutput",
                "success": true,
                "responseContext": response_context(),
                "metadata": metadata_json(&result),
            });
            return answer(ROOT, output, changes);
        }
        Err(DriveError::NotFound) => not_found_error("This object does not exist on this server."),
        Err(DriveError::InvalidParent) => {
            not_found_error("The destination folder does not exist on this server.")
        }
        Err(DriveError::MoveIntoItself) => {
            user_facing_error("A folder cannot be moved into itself.")
        }
        Err(err) => return Err(err.into()),
    };
    answer(ROOT, refusal, vec![])
}

/// ops §4.2: `metadata` is not selected.
async fn trash_object(store: &DriveStore, input: &Value) -> OpResult {
    match store.trash(uid_input(input)?).await {
        Ok(Mutation { changes, .. }) => answer(
            "trashObject",
            json!({"__typename": "TrashObjectOutput", "success": true, "responseContext": response_context()}),
            changes,
        ),
        Err(DriveError::NotFound) => answer(
            "trashObject",
            not_found_error("This object does not exist on this server."),
            vec![],
        ),
        Err(err) => Err(err.into()),
    }
}

/// ops §4.3: the returned metadata replaces the terminal's, so it carries
/// `trashedTs: null` and the parent the object is restored into.
async fn untrash_object(store: &DriveStore, input: &Value) -> OpResult {
    match store.untrash(uid_input(input)?).await {
        Ok(Mutation { result, changes }) => answer(
            "untrashObject",
            json!({
                "__typename": "UntrashObjectOutput",
                "success": true,
                "responseContext": response_context(),
                "metadata": metadata_json(&result),
            }),
            changes,
        ),
        Err(DriveError::NotFound) => answer(
            "untrashObject",
            not_found_error("This object does not exist on this server."),
            vec![],
        ),
        Err(err) => Err(err.into()),
    }
}

fn deleted_output(typename: &str, uids: Vec<String>) -> Value {
    json!({"__typename": typename, "deletedUids": uids, "responseContext": response_context(), "success": true})
}

/// ops §4.4: the terminal removes exactly the listed uids, so every descendant is
/// listed. A uid the store does not have is listed too, so that a delete repeated
/// after a lost answer still removes the object from the terminal; it gets no
/// tombstone, and no other terminal is told about it.
async fn delete_object(store: &DriveStore, input: &Value) -> OpResult {
    let uid = uid_input(input)?;
    let Mutation { result, changes } = store.delete(uid).await?;
    let mut uids: Vec<String> = result.into_iter().map(|(uid, _)| uid).collect();
    if uids.is_empty() {
        uids.push(uid.to_owned());
    }
    answer(
        "deleteObject",
        deleted_output("DeleteObjectOutput", uids),
        changes,
    )
}

/// ops §4.5.
async fn empty_trash(store: &DriveStore, input: &Value) -> OpResult {
    if !owner_is_personal(input) {
        return answer("emptyTrash", not_available_error(), vec![]);
    }
    let Mutation { result, changes } = store.empty_trash().await?;
    let uids = result.into_iter().map(|(uid, _)| uid).collect();
    answer(
        "emptyTrash",
        deleted_output("EmptyTrashOutput", uids),
        changes,
    )
}

/// ops §4.6: one user, so the lock is always granted; the metadata names the
/// local user as the editor while any terminal holds it. Grabs and give-ups are
/// counted (`DriveStore::hold`, `release`).
///
/// A created notebook counts one hold for its creator (`create_notebook`).
///
/// Pushes differ from sync §4.5 ("edit lock taken/released -> ObjectMetadataUpdated"):
/// - Content changes of a held notebook are not pushed (`http::is_pushed`): a
///   pushed update resets an open editor and drops unsaved typing (plan, Task 6
///   finding 22).
/// - A grab pushes nothing. A pushed "editor: test_user_uid" would make every
///   terminal believe it holds the notebook, and one viewing it would then send
///   a give-up when its pane closes (`notebook.rs` `on_detach`), releasing
///   another terminal's hold.
/// - The last give-up pushes the notebook's content, then its metadata, so that
///   terminals that missed updates catch up.
/// - A give-up that leaves other holds answers with `currentEditorUid: null` (the
///   stored state stays held, nothing is pushed). The terminal applies the answer
///   unconditionally; were it told it still holds the notebook, it would send
///   another give-up when the pane closes and release someone else's hold.
async fn edit_access(store: &DriveStore, input: &Value, root: &str, held: bool) -> OpResult {
    let uid = uid_input(input)?;
    let outcome = if held {
        store
            .hold(uid)
            .await
            .map(|Mutation { result, .. }| (result, vec![]))
    } else {
        store.release(uid).await.map(
            |Mutation {
                 result: (mut object, still_held),
                 changes,
             }| {
                if still_held {
                    object.current_editor = false;
                    (object, vec![])
                } else if changes.is_empty() {
                    (object, vec![])
                } else {
                    (
                        object.clone(),
                        vec![Change::Content(object.clone()), Change::Metadata(object)],
                    )
                }
            },
        )
    };
    match outcome {
        Ok((object, changes)) => {
            let output = json!({
                "__typename": "UpdateNotebookEditAccessOutput",
                "accepted": true,
                "metadata": metadata_json(&object),
                "responseContext": response_context(),
            });
            answer(root, output, changes)
        }
        Err(DriveError::NotFound) => answer(
            root,
            not_found_error("This notebook does not exist on this server."),
            vec![],
        ),
        Err(err) => Err(err.into()),
    }
}

/// ops §3.8: the history's `latestProcessedAtTimestamp` must be set, or the
/// terminal rejects the answer. `jsonData` is not stored.
async fn record_object_action(store: &DriveStore, input: &Value) -> OpResult {
    const ROOT: &str = "recordObjectAction";
    let uid = uid_input(input)?;
    let action = required_str(input, "action")?;
    if action != "EXECUTED" {
        return Err(bad("action must be EXECUTED".into()));
    }
    let ts = Timestamp::parse_wire(required_str(input, "timestamp")?)
        .ok_or_else(|| bad("timestamp must be an RFC 3339 time".into()))?;
    match store.record_action(uid, action.to_owned(), ts).await {
        Ok(Mutation { result, changes }) => {
            let history = action_history_json(&result).ok_or_else(|| {
                OpError::Storage(DriveError::Storage(
                    "a recorded action has no history".into(),
                ))
            })?;
            answer(
                ROOT,
                json!({"__typename": "RecordObjectActionOutput", "history": history,
                       "responseContext": response_context()}),
                changes,
            )
        }
        Err(DriveError::NotFound) => answer(
            ROOT,
            not_found_error("This object does not exist on this server."),
            vec![],
        ),
        Err(err) => Err(err.into()),
    }
}

// ---------------------------------------------------------------- fixed answers

/// ops §1.20: no cloud environments.
fn cloud_environments() -> Value {
    data(
        "getCloudEnvironments",
        json!({"__typename": "GetCloudEnvironmentsOutput", "cloudEnvironments": [],
               "responseContext": response_context()}),
    )
}

/// graphql-notes B5.2, sync §3: the teamless answer, no workspace, no team.
/// The charge unit makes the terminal show usage in dollars (the estimates of
/// `agent::events`); without a purchase policy it offers nothing to buy.
fn workspaces_metadata() -> Value {
    json!({"data": {
        "user": {"__typename": "UserOutput", "user": {
            "profile": {"uid": LOCAL_USER_UID},
            "aiCreditAvailability": {"available": true, "denialReason": "NONE", "creditSource": null},
            "billingMetadata": {"tier": {"chargeUnit": "CENTS", "purchaseAddOnCreditsPolicy": null}},
            "workspaces": [],
            "experiments": null,
            "discoverableTeams": []}},
        "pricingInfo": {"__typename": "PricingInfoUnavailable"},
    }})
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
