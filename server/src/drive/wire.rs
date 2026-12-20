//! JSON for the shared selection fragments of the Drive operations
//! (docs/research/drive-object-operations.md §2.2-§2.3).
//!
//! Every selected key is always present, `null` where nullable. Everything
//! belongs to the one local user, so owner, space and editors are always
//! `test_user_uid` and there are never guests or link sharing.

use serde_json::{json, Value};

use super::{ActionHistory, ObjectKind, StoredObject};

/// The user uid of the login-free terminal (ops §7).
pub const LOCAL_USER_UID: &str = "test_user_uid";

/// The message of every operation that involves other people.
pub const NOT_AVAILABLE: &str = "Not available on this server.";

pub fn response_context() -> Value {
    json!({"serverVersion": null})
}

/// The `__typename` of an object of `kind` in a `CloudObject` union.
pub fn typename(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Notebook => "Notebook",
        ObjectKind::Workflow => "Workflow",
        ObjectKind::Folder => "Folder",
        ObjectKind::GenericStringObject => "GenericStringObject",
    }
}

/// `space` of the permissions and the `Space` container: the personal drive.
fn personal_space() -> Value {
    json!({"uid": LOCAL_USER_UID, "type": "User"})
}

/// The `META` fragment.
pub fn metadata_json(object: &StoredObject) -> Value {
    let parent = match &object.parent {
        Some(folder) => json!({"__typename": "FolderContainer", "folderUid": folder}),
        None => json!({"__typename": "Space", "uid": LOCAL_USER_UID, "type": "User"}),
    };
    json!({
        "creatorUid": LOCAL_USER_UID,
        "currentEditorUid": if object.current_editor { json!(LOCAL_USER_UID) } else { Value::Null },
        "isWelcomeObject": false,
        "lastEditorUid": LOCAL_USER_UID,
        "metadataLastUpdatedTs": object.metadata_ts.to_wire(),
        "parent": parent,
        "revisionTs": object.revision.to_wire(),
        "trashedTs": object.trashed_ts.map(|ts| ts.to_wire()),
        "uid": object.uid,
    })
}

/// The timestamp sent as `permissions.lastUpdatedTs`.
///
/// Permissions never change for a single user, and nothing stores a separate
/// permissions time, so the metadata time stands in: it changes only together
/// with `metadataLastUpdatedTs`, so it never makes the poll return an object
/// that would not have been returned anyway.
pub fn permissions_ts(object: &StoredObject) -> super::Timestamp {
    object.metadata_ts
}

/// The `PERM` fragment.
pub fn permissions_json(object: &StoredObject) -> Value {
    json!({
        "guests": [],
        "lastUpdatedTs": permissions_ts(object).to_wire(),
        "anyoneLinkSharing": null,
        "space": personal_space(),
    })
}

/// The object as selected by `NOTEBOOK`, `WORKFLOW`, `FOLDER` or `GSO`.
pub fn object_json(object: &StoredObject) -> Value {
    let metadata = metadata_json(object);
    let permissions = permissions_json(object);
    match object.kind {
        ObjectKind::Notebook => json!({
            "data": object.data,
            "title": object.title.as_deref().unwrap_or(""),
            "aiDocumentId": object.ai_document_id,
            "metadata": metadata,
            "permissions": permissions,
        }),
        ObjectKind::Workflow => json!({
            "data": object.data,
            "metadata": metadata,
            "permissions": permissions,
        }),
        ObjectKind::Folder => json!({
            "name": object.title.as_deref().unwrap_or(""),
            "metadata": metadata,
            "permissions": permissions,
            "isWarpPack": false,
        }),
        ObjectKind::GenericStringObject => json!({
            "format": object.format.as_deref().unwrap_or(""),
            "metadata": metadata,
            "permissions": permissions,
            "serializedModel": object.data,
        }),
    }
}

/// The object with its `__typename`, as a member of a `CloudObject` union.
pub fn typed_object_json(object: &StoredObject) -> Value {
    let mut value = object_json(object);
    value["__typename"] = json!(typename(object.kind));
    value
}

/// The `HISTORY` fragment, or `None` when nothing in it has been processed.
pub fn action_history_json(history: &ActionHistory) -> Option<Value> {
    let latest_processed = history.actions.iter().map(|a| a.processed_ts).max()?;
    let latest = history.actions.iter().map(|a| a.ts).max()?;
    let actions: Vec<Value> = history
        .actions
        .iter()
        .map(|action| {
            json!({
                "__typename": "SingleAction",
                "actionType": action.action_type,
                "processedAtTimestamp": action.processed_ts.to_wire(),
                "timestamp": action.ts.to_wire(),
            })
        })
        .collect();
    Some(json!({
        "actions": actions,
        "latestProcessedAtTimestamp": latest_processed.to_wire(),
        "latestTimestamp": latest.to_wire(),
        "objectType": typename(history.kind),
        "uid": history.uid,
    }))
}

/// A `UserFacingError` result carrying a `PlatformError`, whose `message` the terminal shows.
///
/// `PlatformError` is a type the terminal knows, unlike an invented one that would
/// rely on the decoder's fallback (ops §10 UNKNOWN 3); it needs the whole `info` block.
pub fn user_facing_error(message: &str) -> Value {
    platform_error("INVALID_REQUEST", 400, message)
}

/// A `UserFacingError` for an object that does not exist.
pub fn not_found_error(message: &str) -> Value {
    platform_error("RESOURCE_NOT_FOUND", 404, message)
}

/// A `UserFacingError` for an operation that involves other people.
pub fn not_available_error() -> Value {
    platform_error("OPERATION_NOT_SUPPORTED", 501, NOT_AVAILABLE)
}

fn platform_error(code: &str, http_status: u16, message: &str) -> Value {
    json!({
        "__typename": "UserFacingError",
        "error": {
            "__typename": "PlatformError",
            "message": message,
            "detail": null,
            "info": {
                "errorMessage": message,
                "code": code,
                "httpStatus": http_status,
                "userFacingMessages": [{"format": "PLAIN_TEXT", "message": message}],
                "detail": null,
                "retryable": false,
                "isUserError": true,
                "metadata": [],
                "debug": null,
                "metricsCategory": "drive",
                "traceId": null,
            },
        },
        "responseContext": response_context(),
    })
}

/// The `UserFacingError` the terminal treats as a uniqueness-key conflict (ops §3.1, §9).
pub fn unique_key_conflict_error() -> Value {
    json!({
        "__typename": "UserFacingError",
        "error": {
            "__typename": "GenericStringObjectUniqueKeyConflict",
            "message": "An object with this key already exists.",
        },
        "responseContext": response_context(),
    })
}
