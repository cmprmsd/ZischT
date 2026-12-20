//! One handler per Drive GraphQL operation: variables in, the complete response body out
//! (docs/research/drive-object-operations.md §1-§5, drive-sync-notes.md §2-§3).
//!
//! Object content is opaque here and never logged; error reasons name fields, never values.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::wire::{
    action_history_json, not_available_error, not_found_error, object_json, permissions_ts, response_context,
    typed_object_json, unique_key_conflict_error, LOCAL_USER_UID,
};
use super::{ActionHistory, DriveError, DriveStore, NewObject, ObjectKind, StoredObject, Timestamp, UpdateOutcome};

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

type OpResult = Result<Value, OpError>;

/// Answers `operation` if it is a Drive operation; `None` otherwise.
pub async fn handle(store: &DriveStore, operation: &str, variables: &Value) -> Option<OpResult> {
    let input = &variables["input"];
    Some(match operation {
        "GetUpdatedCloudObjects" => updated_cloud_objects(store, input).await,
        "GetCloudObject" => cloud_object(store, input).await,
        "CreateNotebook" => create_notebook(store, input).await,
        "UpdateNotebook" => update_notebook(store, input).await,
        "CreateWorkflow" => create_workflow(store, input).await,
        "UpdateWorkflow" => update_workflow(store, input).await,
        "CreateFolder" => create_folder(store, input).await,
        "UpdateFolder" => update_folder(store, input).await,
        "CreateGenericStringObject" => create_generic_string_object(store, input).await,
        "UpdateGenericStringObject" => update_generic_string_object(store, input).await,
        "BulkCreateObjects" => bulk_create_objects(store, input).await,
        "GetCloudEnvironmentsQuery" => Ok(cloud_environments()),
        "GetWorkspacesMetadataForUser" => Ok(workspaces_metadata()),
        _ => return None,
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
    input.get(key).and_then(Value::as_str).ok_or_else(|| bad(format!("{key} must be a string")))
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
    Ok(optional_str(input, "revisionTs")?.map(|text| Timestamp::parse_wire(&text).unwrap_or(Timestamp(i64::MIN))))
}

/// A timestamp from a version vector; null and unparseable both mean "matches nothing".
fn version(entry: &Value, key: &str) -> Option<Timestamp> {
    entry.get(key).and_then(Value::as_str).and_then(Timestamp::parse_wire)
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
    permissions: Option<Timestamp>,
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
async fn updated_cloud_objects(store: &DriveStore, input: &Value) -> OpResult {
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
            let uid = required_str(entry, "uid").map_err(|_| bad(format!("{name}[].uid must be a string")))?;
            let state = Held {
                list,
                revision: version(entry, "revisionTs"),
                metadata: version(entry, "metadataTs"),
                permissions: version(entry, "permissionsTs"),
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
            Some(state) => {
                state.revision != Some(object.revision)
                    || state.metadata != Some(object.metadata_ts)
                    || state.permissions != Some(permissions_ts(object))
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
    let unknown: Vec<String> = order.into_iter().filter(|uid| !stored.contains(uid.as_str())).collect();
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
async fn cloud_object(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let Some(object) = store.get(uid).await? else {
        return Ok(data("cloudObject", not_found_error("This object does not exist on this server.")));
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
    let histories: Vec<Value> =
        store.action_histories(uids).await?.iter().filter_map(action_history_json).collect();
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
    objects.into_iter().filter(|o| o.uid != folder && inside.contains(&o.uid)).collect()
}

// ---------------------------------------------------------------- creates

/// Creates `objects` in one transaction. `Ok(Err(answer))` is a refusal the terminal
/// is told about as the operation's result.
async fn create_all(store: &DriveStore, objects: Vec<NewObject>) -> Result<Result<Vec<StoredObject>, Value>, OpError> {
    match store.insert_all(objects).await {
        Ok(created) => Ok(Ok(created)),
        Err(DriveError::InvalidParent) => {
            Ok(Err(not_found_error("The folder for this object does not exist on this server.")))
        }
        Err(DriveError::UniqueKeyConflict) => Ok(Err(unique_key_conflict_error())),
        Err(err) => Err(OpError::Storage(err)),
    }
}

async fn create_one(store: &DriveStore, new: NewObject) -> Result<Result<StoredObject, Value>, OpError> {
    Ok(create_all(store, vec![new]).await?.map(|mut created| created.remove(0)))
}

async fn create_notebook(store: &DriveStore, input: &Value) -> OpResult {
    let mut new = NewObject::new(ObjectKind::Notebook, required_str(input, "data")?);
    new.title = optional_str(input, "title")?;
    new.ai_document_id = optional_str(input, "aiDocumentId")?;
    new.parent = optional_str(input, "initialFolderId")?;
    if !owner_is_personal(input) {
        return Ok(data("createNotebook", not_available_error()));
    }
    Ok(data(
        "createNotebook",
        match create_one(store, new).await? {
            Ok(notebook) => json!({
                "__typename": "CreateNotebookOutput",
                "notebook": object_json(&notebook),
                "responseContext": response_context(),
                "revisionTs": notebook.revision.to_wire(),
            }),
            Err(refusal) => refusal,
        },
    ))
}

async fn create_workflow(store: &DriveStore, input: &Value) -> OpResult {
    let mut new = NewObject::new(ObjectKind::Workflow, required_str(input, "data")?);
    new.parent = optional_str(input, "initialFolderId")?;
    if !owner_is_personal(input) {
        return Ok(data("createWorkflow", not_available_error()));
    }
    Ok(data(
        "createWorkflow",
        match create_one(store, new).await? {
            Ok(workflow) => json!({
                "__typename": "CreateWorkflowOutput",
                "responseContext": response_context(),
                "revisionTs": workflow.revision.to_wire(),
                "workflow": object_json(&workflow),
            }),
            Err(refusal) => refusal,
        },
    ))
}

/// ops §3.1: `CreateFolderOutput` has no top-level `revisionTs`.
async fn create_folder(store: &DriveStore, input: &Value) -> OpResult {
    let mut new = NewObject::new(ObjectKind::Folder, "");
    new.title = Some(required_str(input, "name")?.to_owned());
    new.parent = optional_str(input, "initialFolderId")?;
    if !owner_is_personal(input) {
        return Ok(data("createFolder", not_available_error()));
    }
    Ok(data(
        "createFolder",
        match create_one(store, new).await? {
            Ok(folder) => json!({
                "__typename": "CreateFolderOutput",
                "folder": object_json(&folder),
                "responseContext": response_context(),
            }),
            Err(refusal) => refusal,
        },
    ))
}

/// A `GenericStringObjectInput` (ops §3.6) and its client id.
fn generic_string_object(input: &Value) -> Result<(String, NewObject), OpError> {
    let client_id = required_str(input, "clientId")?.to_owned();
    let mut new = NewObject::new(ObjectKind::GenericStringObject, required_str(input, "serializedModel")?);
    new.format = Some(required_str(input, "format")?.to_owned());
    new.parent = optional_str(input, "initialFolderId")?;
    new.uniqueness_key = match input.get("uniquenessKey") {
        None | Some(Value::Null) => None,
        Some(key) => Some(required_str(key, "key").map_err(|_| bad("uniquenessKey.key must be a string".into()))?.to_owned()),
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
    let object = input.get("genericStringObject").ok_or_else(|| bad("genericStringObject is missing".into()))?;
    let (client_id, new) = generic_string_object(object)?;
    if !owner_is_personal(input) {
        return Ok(data("createGenericStringObject", not_available_error()));
    }
    Ok(data(
        "createGenericStringObject",
        match create_one(store, new).await? {
            Ok(object) => created_generic_string_object(&client_id, &object),
            Err(refusal) => refusal,
        },
    ))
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
    let parsed = entries.iter().map(generic_string_object).collect::<Result<Vec<_>, _>>()?;
    if !owner_is_personal(batch) {
        return Ok(data("bulkCreateObjects", not_available_error()));
    }
    let (client_ids, objects): (Vec<String>, Vec<NewObject>) = parsed.into_iter().unzip();
    Ok(data(
        "bulkCreateObjects",
        match create_all(store, objects).await? {
            Ok(created) => {
                let objects: Vec<Value> = client_ids
                    .iter()
                    .zip(&created)
                    .map(|(client_id, object)| {
                        let mut entry = created_generic_string_object(client_id, object);
                        entry.as_object_mut().map(|e| e.remove("__typename"));
                        entry
                    })
                    .collect();
                json!({
                    "__typename": "BulkCreateObjectsOutput",
                    "genericStringObjects": {"objects": objects},
                    "responseContext": response_context(),
                })
            }
            Err(refusal) => refusal,
        },
    ))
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
fn update_answer(outcome: UpdateOutcome, output: &str, rejected: &str, conflicting: &str, missing: &str) -> Value {
    let update = match outcome {
        UpdateOutcome::Updated(object) => update_success(&object),
        UpdateOutcome::Rejected(object) => json!({
            "__typename": rejected,
            conflicting: object_json(&object),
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
    let outcome = store.update_content(uid, ObjectKind::Notebook, expected, title, data_text).await?;
    Ok(data(
        "updateNotebook",
        update_answer(outcome, "UpdateNotebookOutput", "NotebookUpdateRejected", "conflictingNotebook",
                      "This notebook does not exist on this server."),
    ))
}

async fn update_workflow(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let data_text = required_str(input, "data")?.to_owned();
    let expected = expected_revision(input)?;
    let outcome = store.update_content(uid, ObjectKind::Workflow, expected, None, data_text).await?;
    Ok(data(
        "updateWorkflow",
        update_answer(outcome, "UpdateWorkflowOutput", "WorkflowUpdateRejected", "conflictingWorkflow",
                      "This workflow does not exist on this server."),
    ))
}

async fn update_generic_string_object(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let model = required_str(input, "serializedModel")?.to_owned();
    let expected = expected_revision(input)?;
    let outcome = store.update_content(uid, ObjectKind::GenericStringObject, expected, None, model).await?;
    Ok(data(
        "updateGenericStringObject",
        update_answer(outcome, "UpdateGenericStringObjectOutput", "GenericStringObjectUpdateRejected",
                      "conflictingGenericStringObject", "This object does not exist on this server."),
    ))
}

/// ops §3.5: a rename carries no revision (last write wins) and `update` is a plain
/// `ObjectUpdateSuccess` without `__typename`.
async fn update_folder(store: &DriveStore, input: &Value) -> OpResult {
    let uid = required_str(input, "uid")?;
    let name = required_str(input, "name")?.to_owned();
    let answer = match store.update_content(uid, ObjectKind::Folder, None, Some(name), String::new()).await? {
        UpdateOutcome::Updated(folder) => json!({
            "__typename": "UpdateFolderOutput",
            "responseContext": response_context(),
            "update": {"lastEditorUid": LOCAL_USER_UID, "revisionTs": folder.revision.to_wire()},
        }),
        UpdateOutcome::NotFound => not_found_error("This folder does not exist on this server."),
        UpdateOutcome::Rejected(_) => {
            return Err(OpError::Storage(DriveError::Storage("an update without a revision was rejected".into())))
        }
    };
    Ok(data("updateFolder", answer))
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
fn workspaces_metadata() -> Value {
    json!({"data": {
        "user": {"__typename": "UserOutput", "user": {
            "profile": {"uid": LOCAL_USER_UID},
            "aiCreditAvailability": {"available": true, "denialReason": "NONE", "creditSource": null},
            "billingMetadata": null,
            "workspaces": [],
            "experiments": null,
            "discoverableTeams": []}},
        "pricingInfo": {"__typename": "PricingInfoUnavailable"},
    }})
}

#[cfg(test)]
#[path = "ops_tests.rs"]
mod tests;
