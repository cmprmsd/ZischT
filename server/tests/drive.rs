//! HTTP-level tests of the Drive operations (`/graphql/v2?op=<Name>`), against
//! an in-memory store. Request variables follow docs/research/drive-object-operations.md
//! (ops) and drive-sync-notes.md (sync).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;
use warp_local_server::config::Config;
use warp_local_server::drive::{is_valid_uid, new_uid, DriveStore, ObjectKind, Timestamp};
use warp_local_server::http::{router, AppState, Capture};
use warp_local_server::provider::Providers;

const OWNER: &str = "test_user_uid";

fn app_with_token(token: Option<&str>) -> (Router, DriveStore) {
    app_with(token, None)
}

fn app_with(token: Option<&str>, capture: Option<Capture>) -> (Router, DriveStore) {
    let token_line = token.map(|t| format!("token = \"{t}\"\n")).unwrap_or_default();
    let text = format!(
        "{token_line}default_model = \"local/m\"\n[[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n"
    );
    let config = Config::from_toml(&text).unwrap();
    let providers = Providers::from_config(&config);
    let drive = DriveStore::open_in_memory().unwrap();
    let app = router(AppState {
        config: Arc::new(config),
        providers: Arc::new(providers),
        drive: drive.clone(),
        capture,
    });
    (app, drive)
}

fn app() -> (Router, DriveStore) {
    app_with_token(None)
}

async fn post_raw(app: &Router, op: &str, auth: Option<&str>, body: String) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(format!("/graphql/v2?op={op}"))
        .header("content-type", "application/json");
    if let Some(auth) = auth {
        builder = builder.header("authorization", auth);
    }
    let response = app.clone().oneshot(builder.body(Body::from(body)).unwrap()).await.unwrap();
    let status = response.status();
    (status, to_bytes(response.into_body(), usize::MAX).await.unwrap().to_vec())
}

/// Posts the body the terminal sends and returns the status and the JSON answer.
async fn call_with(app: &Router, op: &str, auth: Option<&str>, input: Value) -> (StatusCode, Value) {
    let body = json!({
        "query": "query text is never parsed",
        "variables": {"input": input, "requestContext": {"clientContext": {"version": "v0"}, "osContext": {}}},
        "operationName": op,
    });
    let (status, bytes) = post_raw(app, op, auth, body.to_string()).await;
    let value = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
    (status, value)
}

async fn call(app: &Router, op: &str, input: Value) -> Value {
    let (status, value) = call_with(app, op, None, input).await;
    assert_eq!(status, StatusCode::OK, "{op}: {value}");
    value
}

fn owner() -> Value {
    json!({"uid": OWNER, "type": "User"})
}

fn notebook_input(title: &str, data: &str, folder: Option<&str>) -> Value {
    json!({"aiDocumentId": null, "conversationId": null, "data": data, "entrypoint": "DriveIndex",
           "initialFolderId": folder, "owner": owner(), "title": title})
}

fn workflow_input(data: &str, folder: Option<&str>) -> Value {
    json!({"data": data, "entrypoint": "DriveIndex", "initialFolderId": folder, "owner": owner()})
}

fn folder_input(name: &str, folder: Option<&str>) -> Value {
    json!({"initialFolderId": folder, "name": name, "owner": owner()})
}

fn client_id(n: u32) -> String {
    format!("Client-6f1c0f5e-1a2b-4c3d-8e9f-{n:012}")
}

fn gso(client: &str, format: &str, model: &str, key: Option<&str>) -> Value {
    json!({"clientId": client, "entrypoint": "Unknown", "format": format, "initialFolderId": null,
           "serializedModel": model,
           "uniquenessKey": key.map(|k| json!({"key": k, "uniquePer": "User"}))})
}

fn gso_input(client: &str, format: &str, model: &str, key: Option<&str>) -> Value {
    json!({"genericStringObject": gso(client, format, model, key), "owner": owner()})
}

fn poll_input(force: bool, notebooks: Vec<Value>) -> Value {
    json!({"folders": [], "forceRefresh": force, "genericStringObjects": [], "notebooks": notebooks, "workflows": []})
}

/// The `UpdatedObjectInput` the terminal sends for an object it holds.
fn versions(object: &Value) -> Value {
    json!({"actionsTs": null,
           "metadataTs": object["metadata"]["metadataLastUpdatedTs"],
           "permissionsTs": object["permissions"]["lastUpdatedTs"],
           "revisionTs": object["metadata"]["revisionTs"],
           "uid": object["metadata"]["uid"]})
}

async fn poll(app: &Router, input: Value) -> Value {
    let answer = call(app, "GetUpdatedCloudObjects", input).await;
    let output = answer["data"]["updatedCloudObjects"].clone();
    assert_eq!(output["__typename"], json!("UpdatedCloudObjectsOutput"), "{answer}");
    output
}

async fn create_notebook(app: &Router, title: &str, data: &str, folder: Option<&str>) -> Value {
    let answer = call(app, "CreateNotebook", notebook_input(title, data, folder)).await;
    let output = &answer["data"]["createNotebook"];
    assert_eq!(output["__typename"], json!("CreateNotebookOutput"), "{answer}");
    output["notebook"].clone()
}

async fn create_folder(app: &Router, name: &str, folder: Option<&str>) -> Value {
    let answer = call(app, "CreateFolder", folder_input(name, folder)).await;
    let output = &answer["data"]["createFolder"];
    assert_eq!(output["__typename"], json!("CreateFolderOutput"), "{answer}");
    output["folder"].clone()
}

async fn create_workflow(app: &Router, data: &str, folder: Option<&str>) -> Value {
    let answer = call(app, "CreateWorkflow", workflow_input(data, folder)).await;
    let output = &answer["data"]["createWorkflow"];
    assert_eq!(output["__typename"], json!("CreateWorkflowOutput"), "{answer}");
    output["workflow"].clone()
}

fn uid_of(object: &Value) -> String {
    object["metadata"]["uid"].as_str().unwrap().to_owned()
}

fn assert_wire_timestamp(value: &Value) {
    let text = value.as_str().unwrap_or_else(|| panic!("not a timestamp: {value}"));
    let b = text.as_bytes();
    assert_eq!(b.len(), 27, "{text}");
    assert!(text.ends_with('Z') && b[10] == b'T' && b[19] == b'.', "{text}");
    assert_eq!(Timestamp::parse_wire(text).unwrap().to_wire(), text);
}

/// The metadata and permissions fragments for an object of the one local user.
fn assert_personal_fragments(object: &Value, parent: Option<&str>) {
    let metadata = &object["metadata"];
    let keys: BTreeSet<&str> = metadata.as_object().unwrap().keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = [
        "creatorUid", "currentEditorUid", "isWelcomeObject", "lastEditorUid", "metadataLastUpdatedTs",
        "parent", "revisionTs", "trashedTs", "uid",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected);
    assert!(is_valid_uid(metadata["uid"].as_str().unwrap()), "{metadata}");
    assert_eq!(metadata["creatorUid"], json!(OWNER));
    assert_eq!(metadata["lastEditorUid"], json!(OWNER));
    assert_eq!(metadata["currentEditorUid"], Value::Null);
    assert_eq!(metadata["isWelcomeObject"], json!(false));
    assert_eq!(metadata["trashedTs"], Value::Null);
    assert_wire_timestamp(&metadata["revisionTs"]);
    assert_wire_timestamp(&metadata["metadataLastUpdatedTs"]);
    match parent {
        None => assert_eq!(metadata["parent"], json!({"__typename": "Space", "uid": OWNER, "type": "User"})),
        Some(folder) => assert_eq!(metadata["parent"], json!({"__typename": "FolderContainer", "folderUid": folder})),
    }
    let permissions = &object["permissions"];
    assert_wire_timestamp(&permissions["lastUpdatedTs"]);
    assert_eq!(
        permissions,
        &json!({"guests": [], "lastUpdatedTs": permissions["lastUpdatedTs"], "anyoneLinkSharing": null,
                "space": {"uid": OWNER, "type": "User"}})
    );
}

fn listed<'a>(output: &'a Value, list: &str) -> Vec<&'a Value> {
    output[list].as_array().map(|items| items.iter().collect()).unwrap_or_default()
}

fn no_deletions() -> Value {
    json!({"folderUids": null, "genericStringObjectUids": null, "notebookUids": null, "workflowUids": null})
}

// ---------------------------------------------------------------- the poll

#[tokio::test]
async fn first_poll_of_an_empty_store_matches_the_minimal_answer() {
    let (app, _) = app();
    let answer = call(&app, "GetUpdatedCloudObjects", poll_input(true, vec![])).await;
    let expected = json!({"data":{"updatedCloudObjects":{"__typename":"UpdatedCloudObjectsOutput",
      "actionHistories":null,
      "deletedObjectUids":{"folderUids":null,"genericStringObjectUids":null,
                           "notebookUids":null,"workflowUids":null},
      "folders":null,"genericStringObjects":null,"mcpGallery":null,"notebooks":null,
      "responseContext":{"serverVersion":null},"userProfiles":null,"workflows":null}}});
    assert_eq!(answer, expected);
}

#[tokio::test]
async fn created_notebook_comes_back_in_the_next_poll() {
    let (app, _) = app();
    let answer = call(&app, "CreateNotebook", notebook_input("My notebook", "# body", None)).await;
    let output = &answer["data"]["createNotebook"];
    assert_eq!(output["__typename"], json!("CreateNotebookOutput"));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let notebook = &output["notebook"];
    assert_eq!(notebook["data"], json!("# body"));
    assert_eq!(notebook["title"], json!("My notebook"));
    assert_eq!(notebook["aiDocumentId"], Value::Null);
    assert_personal_fragments(notebook, None);
    // ops §3.1: CreateNotebook's revision is read from the top-level revisionTs.
    assert_eq!(output["revisionTs"], notebook["metadata"]["revisionTs"]);

    let polled = poll(&app, poll_input(false, vec![])).await;
    assert_eq!(listed(&polled, "notebooks"), vec![notebook]);
    assert_eq!(polled["deletedObjectUids"], no_deletions());
}

#[tokio::test]
async fn created_workflow_comes_back_in_the_next_poll() {
    let (app, _) = app();
    let data = r#"{"name":"list","command":"ls -la","tags":[],"description":null,"arguments":[]}"#;
    let answer = call(&app, "CreateWorkflow", workflow_input(data, None)).await;
    let output = &answer["data"]["createWorkflow"];
    assert_eq!(output["__typename"], json!("CreateWorkflowOutput"));
    let workflow = &output["workflow"];
    assert_eq!(workflow.as_object().unwrap().len(), 3, "{workflow}");
    assert_eq!(workflow["data"], json!(data));
    assert_personal_fragments(workflow, None);
    assert_eq!(output["revisionTs"], workflow["metadata"]["revisionTs"]);

    let polled = poll(&app, poll_input(false, vec![])).await;
    assert_eq!(listed(&polled, "workflows"), vec![workflow]);
}

#[tokio::test]
async fn created_folder_comes_back_in_the_next_poll() {
    let (app, _) = app();
    let answer = call(&app, "CreateFolder", folder_input("Scripts", None)).await;
    let output = &answer["data"]["createFolder"];
    assert_eq!(output["__typename"], json!("CreateFolderOutput"));
    // ops §3.1: CreateFolder has no top-level revisionTs; the client reads folder.metadata.revisionTs.
    assert!(output.get("revisionTs").is_none(), "{output}");
    let folder = &output["folder"];
    assert_eq!(folder["name"], json!("Scripts"));
    assert_eq!(folder["isWarpPack"], json!(false));
    assert_personal_fragments(folder, None);
    let child = create_notebook(&app, "Inside", "x", Some(&uid_of(folder))).await;
    assert_personal_fragments(&child, Some(&uid_of(folder)));

    let polled = poll(&app, poll_input(false, vec![])).await;
    assert_eq!(listed(&polled, "folders"), vec![folder]);
    assert_eq!(listed(&polled, "folders")[0]["metadata"]["revisionTs"], folder["metadata"]["revisionTs"]);
    assert_eq!(listed(&polled, "notebooks"), vec![&child]);
}

#[tokio::test]
async fn created_generic_string_object_comes_back_in_the_next_poll() {
    let (app, _) = app();
    let model = r#"{"title":"dev","description":null,"vars":[]}"#;
    let answer =
        call(&app, "CreateGenericStringObject", gso_input(&client_id(1), "JsonEnvVarCollection", model, None)).await;
    let output = &answer["data"]["createGenericStringObject"];
    assert_eq!(output["__typename"], json!("CreateGenericStringObjectOutput"));
    assert_eq!(output["clientId"], json!(client_id(1)));
    let object = &output["genericStringObject"];
    assert_eq!(object["format"], json!("JsonEnvVarCollection"));
    assert_eq!(object["serializedModel"], json!(model));
    assert_personal_fragments(object, None);
    assert_eq!(output["revisionTs"], object["metadata"]["revisionTs"]);

    let polled = poll(&app, poll_input(false, vec![])).await;
    assert_eq!(listed(&polled, "genericStringObjects"), vec![object]);
}

#[tokio::test]
async fn poll_omits_objects_whose_version_vector_matches() {
    let (app, _) = app();
    let notebook = create_notebook(&app, "A", "a", None).await;
    let polled = poll(&app, poll_input(false, vec![versions(&notebook)])).await;
    assert_eq!(polled["notebooks"], Value::Null, "{polled}");
    assert_eq!(polled["deletedObjectUids"], no_deletions());
}

#[tokio::test]
async fn poll_returns_an_object_when_any_timestamp_differs() {
    let (app, _) = app();
    let notebook = create_notebook(&app, "A", "a", None).await;
    let old = "2001-01-01T00:00:00.000000Z";
    for field in ["revisionTs", "metadataTs", "permissionsTs"] {
        for value in [json!(old), Value::Null] {
            if field == "revisionTs" && value.is_null() {
                continue;
            }
            let mut entry = versions(&notebook);
            entry[field] = value.clone();
            let polled = poll(&app, poll_input(false, vec![entry])).await;
            assert_eq!(listed(&polled, "notebooks"), vec![&notebook], "{field} = {value}");
        }
    }
}

#[tokio::test]
async fn force_refresh_returns_everything() {
    let (app, _) = app();
    let a = create_notebook(&app, "A", "a", None).await;
    let b = create_notebook(&app, "B", "b", None).await;
    let polled = poll(&app, poll_input(true, vec![versions(&a), versions(&b)])).await;
    assert_eq!(listed(&polled, "notebooks"), vec![&a, &b]);
}

#[tokio::test]
async fn poll_returns_objects_the_client_did_not_list() {
    let (app, _) = app();
    let known = create_notebook(&app, "Known", "k", None).await;
    let other = create_notebook(&app, "Other", "o", None).await;
    let polled = poll(&app, poll_input(false, vec![versions(&known)])).await;
    assert_eq!(listed(&polled, "notebooks"), vec![&other]);
}

#[tokio::test]
async fn unknown_uids_without_a_tombstone_are_not_reported_deleted() {
    let (app, _) = app();
    let entry = |uid: String| {
        json!({"actionsTs": null, "metadataTs": "2026-01-01T00:00:00.000000Z",
               "permissionsTs": "2026-01-01T00:00:00.000000Z",
               "revisionTs": "2026-01-01T00:00:00.000000Z", "uid": uid})
    };
    let input = json!({"folders": [entry(new_uid())], "forceRefresh": true,
                       "genericStringObjects": [entry(new_uid())], "notebooks": [entry(new_uid())],
                       "workflows": [entry(new_uid())]});
    let polled = poll(&app, input).await;
    assert_eq!(polled["deletedObjectUids"], no_deletions());
    for list in ["folders", "genericStringObjects", "notebooks", "workflows"] {
        assert_eq!(polled[list], Value::Null, "{list}");
    }
}

#[tokio::test]
async fn tombstoned_uid_is_reported_in_the_list_it_was_sent_in() {
    let (app, store) = app();
    let gone = new_uid();
    store.insert_tombstone(&gone, ObjectKind::Workflow).await.unwrap();
    let entry = json!({"actionsTs": null, "metadataTs": null, "permissionsTs": null,
                       "revisionTs": "2026-01-01T00:00:00.000000Z", "uid": gone});
    // Listed as a notebook although the tombstone says workflow: the list it came in decides.
    let polled = poll(&app, poll_input(false, vec![entry.clone(), json!({"actionsTs": null,
        "metadataTs": null, "permissionsTs": null, "revisionTs": "2026-01-01T00:00:00.000000Z",
        "uid": new_uid()})]))
    .await;
    assert_eq!(
        polled["deletedObjectUids"],
        json!({"folderUids": null, "genericStringObjectUids": null, "notebookUids": [gone], "workflowUids": null})
    );
    let input = json!({"folders": [], "forceRefresh": false, "genericStringObjects": [], "notebooks": [],
                       "workflows": [entry]});
    let polled = poll(&app, input).await;
    assert_eq!(polled["deletedObjectUids"]["workflowUids"], json!([gone]));
    assert_eq!(polled["deletedObjectUids"]["notebookUids"], Value::Null);
}

// ---------------------------------------------------------------- updates

#[tokio::test]
async fn stale_revision_is_rejected_with_the_stored_object() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "Title", "first text", None).await;
    let uid = uid_of(&notebook);
    let stale = "2001-01-01T00:00:00.000000Z";
    let answer = call(&app, "UpdateNotebook",
        json!({"data": "second text", "revisionTs": stale, "title": "New", "uid": uid})).await;
    let output = &answer["data"]["updateNotebook"];
    assert_eq!(output["__typename"], json!("UpdateNotebookOutput"), "{answer}");
    assert_eq!(output["update"]["__typename"], json!("NotebookUpdateRejected"));
    assert_eq!(output["update"]["conflictingNotebook"], notebook);
    assert_eq!(output["update"]["revisionTs"], notebook["metadata"]["revisionTs"]);
    let stored = store.get(&uid).await.unwrap().unwrap();
    assert_eq!((stored.title.as_deref(), stored.data.as_str()), (Some("Title"), "first text"));

    let workflow = create_workflow(&app, r#"{"name":"a","command":"a"}"#, None).await;
    let answer = call(&app, "UpdateWorkflow",
        json!({"data": r#"{"name":"b","command":"b"}"#, "revisionTs": stale, "uid": uid_of(&workflow)})).await;
    let update = &answer["data"]["updateWorkflow"]["update"];
    assert_eq!(update["__typename"], json!("WorkflowUpdateRejected"), "{answer}");
    assert_eq!(update["conflictingWorkflow"], workflow);

    let model = r#"{"title":"dev","description":null,"vars":[]}"#;
    let created =
        call(&app, "CreateGenericStringObject", gso_input(&client_id(1), "JsonEnvVarCollection", model, None)).await;
    let object = created["data"]["createGenericStringObject"]["genericStringObject"].clone();
    let answer = call(&app, "UpdateGenericStringObject",
        json!({"revisionTs": stale, "serializedModel": "{}", "uid": uid_of(&object)})).await;
    let update = &answer["data"]["updateGenericStringObject"]["update"];
    assert_eq!(update["__typename"], json!("GenericStringObjectUpdateRejected"), "{answer}");
    assert_eq!(update["conflictingGenericStringObject"], object);
    assert_eq!(update["revisionTs"], object["metadata"]["revisionTs"]);
}

#[tokio::test]
async fn current_or_null_revision_is_accepted_with_a_new_revision() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "Title", "one", None).await;
    let uid = uid_of(&notebook);
    let answer = call(&app, "UpdateNotebook", json!({"data": "two", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Title 2", "uid": uid})).await;
    let output = &answer["data"]["updateNotebook"];
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let update = &output["update"];
    assert_eq!(update["__typename"], json!("ObjectUpdateSuccess"), "{answer}");
    assert_eq!(update["lastEditorUid"], json!(OWNER));
    assert_wire_timestamp(&update["revisionTs"]);
    let stored = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(update["revisionTs"], json!(stored.revision.to_wire()));
    assert!(stored.revision.to_wire() != notebook["metadata"]["revisionTs"].as_str().unwrap());
    assert_eq!((stored.title.as_deref(), stored.data.as_str()), (Some("Title 2"), "two"));

    // ops §3.6: JsonPreference updates carry no revision and always win.
    let created = call(&app, "CreateGenericStringObject",
        gso_input(&client_id(2), "JsonPreference", r#"{"storage_key":"FontSize","value":13.0,"platform":"Global"}"#,
                  Some("Global_FontSize"))).await;
    let gso_uid = uid_of(&created["data"]["createGenericStringObject"]["genericStringObject"]);
    let model = r#"{"storage_key":"FontSize","value":14.0,"platform":"Global"}"#;
    let answer = call(&app, "UpdateGenericStringObject",
        json!({"revisionTs": null, "serializedModel": model, "uid": gso_uid})).await;
    assert_eq!(answer["data"]["updateGenericStringObject"]["update"]["__typename"], json!("ObjectUpdateSuccess"));
    assert_eq!(store.get(&gso_uid).await.unwrap().unwrap().data, model);

    // ops §3.5: folders are renamed without a revision; `update` has no typename.
    let folder = create_folder(&app, "Old", None).await;
    let answer = call(&app, "UpdateFolder", json!({"name": "New", "uid": uid_of(&folder)})).await;
    let output = &answer["data"]["updateFolder"];
    assert_eq!(output["__typename"], json!("UpdateFolderOutput"), "{answer}");
    let stored = store.get(&uid_of(&folder)).await.unwrap().unwrap();
    assert_eq!(output["update"], json!({"lastEditorUid": OWNER, "revisionTs": stored.revision.to_wire()}));
    assert_eq!(stored.title.as_deref(), Some("New"));
}

fn assert_user_facing_error(output: &Value) {
    assert_eq!(output["__typename"], json!("UserFacingError"), "{output}");
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let error = &output["error"];
    assert!(error["message"].as_str().is_some_and(|m| !m.is_empty()), "{output}");
    assert_eq!(error["__typename"], json!("PlatformError"), "{output}");
    let info = &error["info"];
    for key in ["errorMessage", "code", "httpStatus", "userFacingMessages", "retryable", "isUserError", "metadata",
                "metricsCategory"] {
        assert!(!info[key].is_null(), "info.{key} missing: {output}");
    }
}

#[tokio::test]
async fn update_of_a_missing_object_is_a_user_facing_error() {
    let (app, store) = app();
    let ts = "2026-01-01T00:00:00.000000Z";
    let cases = [
        ("UpdateNotebook", "updateNotebook", json!({"data": "x", "revisionTs": ts, "title": "t", "uid": new_uid()})),
        ("UpdateWorkflow", "updateWorkflow", json!({"data": "{}", "revisionTs": ts, "uid": new_uid()})),
        ("UpdateFolder", "updateFolder", json!({"name": "n", "uid": new_uid()})),
        ("UpdateGenericStringObject", "updateGenericStringObject",
         json!({"revisionTs": null, "serializedModel": "{}", "uid": new_uid()})),
    ];
    for (op, field, input) in cases {
        let answer = call(&app, op, input).await;
        assert_user_facing_error(&answer["data"][field]);
    }
    // An object of another kind under that uid is just as missing.
    let notebook = create_notebook(&app, "A", "a", None).await;
    let answer = call(&app, "UpdateWorkflow", json!({"data": "{}", "revisionTs": null, "uid": uid_of(&notebook)})).await;
    assert_user_facing_error(&answer["data"]["updateWorkflow"]);
    assert_eq!(store.get(&uid_of(&notebook)).await.unwrap().unwrap().data, "a");
}

// ---------------------------------------------------------------- creates

#[tokio::test]
async fn repeated_create_with_the_same_client_id_returns_the_first_object() {
    let (app, store) = app();
    let input = gso_input(&client_id(7), "JsonAIExecutionProfile", r#"{"name":"p"}"#, Some("default"));
    let first = call(&app, "CreateGenericStringObject", input.clone()).await;
    let second = call(&app, "CreateGenericStringObject", input).await;
    assert_eq!(first, second);
    assert_eq!(second["data"]["createGenericStringObject"]["__typename"], json!("CreateGenericStringObjectOutput"));
    assert_eq!(store.all().await.unwrap().len(), 1);

    let bulk = json!({"genericStringObjects": {"objects": [
        gso(&client_id(7), "JsonAIExecutionProfile", r#"{"name":"p"}"#, Some("default"))], "owner": owner()}});
    let answer = call(&app, "BulkCreateObjects", bulk).await;
    let objects = &answer["data"]["bulkCreateObjects"]["genericStringObjects"]["objects"];
    assert_eq!(objects[0]["genericStringObject"], first["data"]["createGenericStringObject"]["genericStringObject"]);
    assert_eq!(store.all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn bulk_create_echoes_every_client_id_exactly() {
    let (app, store) = app();
    let ids: Vec<String> = (1..=3).map(client_id).collect();
    let objects: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let model = format!(r#"{{"storage_key":"Key{i}","value":{i},"platform":"Global"}}"#);
            gso(id, "JsonPreference", &model, Some(&format!("Global_Key{i}")))
        })
        .collect();
    let answer = call(&app, "BulkCreateObjects",
        json!({"genericStringObjects": {"objects": objects, "owner": owner()}})).await;
    let output = &answer["data"]["bulkCreateObjects"];
    assert_eq!(output["__typename"], json!("BulkCreateObjectsOutput"), "{answer}");
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let created = output["genericStringObjects"]["objects"].as_array().unwrap();
    assert_eq!(created.len(), 3);
    for (i, (entry, id)) in created.iter().zip(&ids).enumerate() {
        assert_eq!(entry["clientId"], json!(id));
        assert_eq!(entry["responseContext"], json!({"serverVersion": null}));
        let object = &entry["genericStringObject"];
        assert_eq!(object["format"], json!("JsonPreference"));
        assert_eq!(object["serializedModel"], objects[i]["serializedModel"]);
        assert_personal_fragments(object, None);
        // ops §3.1: the bulk revision is read from the object's metadata; keep both equal.
        assert_eq!(entry["revisionTs"], object["metadata"]["revisionTs"]);
    }
    assert_eq!(store.all().await.unwrap().len(), 3);
}

#[tokio::test]
async fn second_object_with_the_same_uniqueness_key_is_a_unique_key_conflict() {
    let (app, store) = app();
    let model = r#"{"storage_key":"FontSize","value":13.0,"platform":"Global"}"#;
    call(&app, "CreateGenericStringObject", gso_input(&client_id(1), "JsonPreference", model, Some("Global_FontSize")))
        .await;
    let answer =
        call(&app, "CreateGenericStringObject", gso_input(&client_id(2), "JsonPreference", model, Some("Global_FontSize")))
            .await;
    let output = &answer["data"]["createGenericStringObject"];
    assert_eq!(output["__typename"], json!("UserFacingError"), "{answer}");
    assert_eq!(output["error"]["__typename"], json!("GenericStringObjectUniqueKeyConflict"));
    assert!(output["error"]["message"].as_str().is_some_and(|m| !m.is_empty()));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    assert_eq!(store.all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn bulk_create_with_one_conflict_creates_nothing() {
    let (app, store) = app();
    let model = r#"{"storage_key":"FontSize","value":13.0,"platform":"Global"}"#;
    call(&app, "CreateGenericStringObject", gso_input(&client_id(1), "JsonPreference", model, Some("Global_FontSize")))
        .await;
    let objects = json!([
        gso(&client_id(2), "JsonPreference", "{\"a\":1}", Some("Global_A")),
        gso(&client_id(3), "JsonPreference", model, Some("Global_FontSize")),
        gso(&client_id(4), "JsonPreference", "{\"b\":1}", Some("Global_B")),
    ]);
    let answer = call(&app, "BulkCreateObjects",
        json!({"genericStringObjects": {"objects": objects, "owner": owner()}})).await;
    let output = &answer["data"]["bulkCreateObjects"];
    assert_eq!(output["__typename"], json!("UserFacingError"), "{answer}");
    assert_eq!(output["error"]["__typename"], json!("GenericStringObjectUniqueKeyConflict"));
    assert_eq!(store.all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn create_in_a_missing_folder_is_a_user_facing_error() {
    let (app, store) = app();
    let missing = new_uid();
    let answer = call(&app, "CreateNotebook", notebook_input("T", "x", Some(&missing))).await;
    assert_user_facing_error(&answer["data"]["createNotebook"]);
    let answer = call(&app, "CreateWorkflow", workflow_input("{}", Some(&missing))).await;
    assert_user_facing_error(&answer["data"]["createWorkflow"]);
    let answer = call(&app, "CreateFolder", folder_input("F", Some(&missing))).await;
    assert_user_facing_error(&answer["data"]["createFolder"]);
    let mut input = gso_input(&client_id(1), "JsonEnvVarCollection", "{}", None);
    input["genericStringObject"]["initialFolderId"] = json!(missing);
    let answer = call(&app, "CreateGenericStringObject", input).await;
    assert_user_facing_error(&answer["data"]["createGenericStringObject"]);
    assert!(store.all().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_team_owner_is_not_available() {
    let (app, store) = app();
    let mut input = notebook_input("T", "x", None);
    input["owner"] = json!({"uid": "team1", "type": "Team"});
    let answer = call(&app, "CreateNotebook", input).await;
    let output = &answer["data"]["createNotebook"];
    assert_user_facing_error(output);
    assert_eq!(output["error"]["message"], json!("Not available on this server."));
    assert!(store.all().await.unwrap().is_empty());
}

// ---------------------------------------------------------------- reads

#[tokio::test]
async fn get_cloud_object_returns_a_folder_as_folder_with_descendants() {
    let (app, _) = app();
    let top = create_folder(&app, "Top", None).await;
    let sub = create_folder(&app, "Sub", Some(&uid_of(&top))).await;
    let deep = create_notebook(&app, "Deep", "d", Some(&uid_of(&sub))).await;
    let flow = create_workflow(&app, r#"{"name":"w","command":"w"}"#, Some(&uid_of(&top))).await;
    create_notebook(&app, "Elsewhere", "e", None).await;

    let answer = call(&app, "GetCloudObject", json!({"uid": uid_of(&top)})).await;
    let output = &answer["data"]["cloudObject"];
    assert_eq!(output["__typename"], json!("CloudObjectOutput"), "{answer}");
    assert_eq!(output["actionHistories"], Value::Null);
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let object = &output["object"];
    assert_eq!(object["__typename"], json!("FolderWithDescendants"));
    assert_eq!(object["folder"], top);
    let mut found: Vec<(String, String)> = object["descendants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["__typename"].as_str().unwrap().to_owned(), uid_of(d)))
        .collect();
    found.sort();
    let mut expected = vec![
        ("Folder".to_owned(), uid_of(&sub)),
        ("Notebook".to_owned(), uid_of(&deep)),
        ("Workflow".to_owned(), uid_of(&flow)),
    ];
    expected.sort();
    assert_eq!(found, expected);
    let deep_entry = object["descendants"].as_array().unwrap().iter().find(|d| uid_of(d) == uid_of(&deep)).unwrap();
    let mut without_typename = deep_entry.clone();
    without_typename.as_object_mut().unwrap().remove("__typename");
    assert_eq!(without_typename, deep);

    let answer = call(&app, "GetCloudObject", json!({"uid": uid_of(&deep)})).await;
    let object = &answer["data"]["cloudObject"]["object"];
    assert_eq!(object["__typename"], json!("Notebook"));
    assert_eq!(object["data"], json!("d"));
}

#[tokio::test]
async fn get_cloud_object_of_a_missing_uid_is_a_user_facing_error() {
    let (app, _) = app();
    let answer = call(&app, "GetCloudObject", json!({"uid": new_uid()})).await;
    assert_user_facing_error(&answer["data"]["cloudObject"]);
}

#[tokio::test]
async fn cloud_environments_are_an_empty_list() {
    let (app, _) = app();
    let body = json!({"query": "q", "variables": {"requestContext": {}}, "operationName": "GetCloudEnvironmentsQuery"});
    let (status, bytes) = post_raw(&app, "GetCloudEnvironmentsQuery", None, body.to_string()).await;
    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(answer, json!({"data":{"getCloudEnvironments":{"__typename":"GetCloudEnvironmentsOutput",
        "cloudEnvironments":[],"responseContext":{"serverVersion":null}}}}));
}

#[tokio::test]
async fn workspace_metadata_reports_no_workspace_and_no_team() {
    let (app, _) = app();
    let body = json!({"query": "q", "variables": {"requestContext": {}}, "operationName": "GetWorkspacesMetadataForUser"});
    let (status, bytes) = post_raw(&app, "GetWorkspacesMetadataForUser", None, body.to_string()).await;
    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_slice(&bytes).unwrap();
    let user = &answer["data"]["user"];
    assert_eq!(user["__typename"], json!("UserOutput"));
    assert_eq!(user["user"]["workspaces"], json!([]));
    assert_eq!(user["user"]["discoverableTeams"], json!([]));
    assert_eq!(user["user"]["aiCreditAvailability"]["available"], json!(true));
    assert_eq!(answer["data"]["pricingInfo"], json!({"__typename": "PricingInfoUnavailable"}));
    assert!(!answer.to_string().contains("Team\""), "{answer}");
}

// ---------------------------------------------------------------- transport

#[tokio::test]
async fn drive_operations_need_the_token() {
    let (app, store) = app_with_token(Some("secret"));
    let (status, _) = call_with(&app, "GetUpdatedCloudObjects", None, poll_input(true, vec![])).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call_with(&app, "CreateNotebook", Some("Bearer wrong"), notebook_input("T", "x", None)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(store.all().await.unwrap().is_empty());
    let (status, answer) =
        call_with(&app, "CreateNotebook", Some("Bearer secret"), notebook_input("T", "x", None)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(store.all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn missing_required_variables_are_a_bad_request() {
    let (app, store) = app();
    let (status, _) = call_with(&app, "CreateNotebook", None, json!({"title": "no data"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call_with(&app, "UpdateNotebook", None, json!({"data": "x"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(store.all().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_two_megabyte_notebook_is_accepted() {
    let (app, store) = app();
    let data: String = "0123456789abcdef\n".repeat(2 * 1024 * 1024 / 17 + 1);
    assert!(data.len() > 2 * 1024 * 1024);
    let notebook = create_notebook(&app, "Big", &data, None).await;
    assert_eq!(notebook["data"].as_str().map(str::len), Some(data.len()));
    assert_eq!(store.get(&uid_of(&notebook)).await.unwrap().unwrap().data, data);
    let polled = poll(&app, poll_input(true, vec![])).await;
    assert_eq!(listed(&polled, "notebooks")[0]["data"], json!(data));
}

/// Collects formatted log output.
#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;
    fn make_writer(&'a self) -> LogBuffer {
        self.clone()
    }
}

#[tokio::test]
async fn content_is_never_logged() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    // Thread-local: only this test's thread logs into the buffer, no global subscriber.
    let _guard = tracing::subscriber::set_default(subscriber);
    let (app, _) = app();
    tracing::info!("capture works");
    let secret = "SECRET-NOTEBOOK-TEXT";
    let title = "SECRET-TITLE";
    let notebook = create_notebook(&app, title, secret, None).await;
    let uid = uid_of(&notebook);
    call(&app, "UpdateNotebook", json!({"data": format!("{secret} 2"), "revisionTs": null, "title": title,
        "uid": uid})).await;
    call(&app, "UpdateNotebook", json!({"data": format!("{secret} 3"), "revisionTs": "2001-01-01T00:00:00.000000Z",
        "title": title, "uid": uid})).await;
    call(&app, "UpdateNotebook", json!({"data": secret, "revisionTs": null, "title": title, "uid": new_uid()})).await;
    call_with(&app, "CreateNotebook", None, json!({"title": secret})).await;
    poll(&app, poll_input(true, vec![])).await;
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("capture works"), "{text}");
    // The handler's own lines are captured too: the bad request above is logged by name.
    assert!(text.contains("drive_bad_request op=CreateNotebook"), "{text}");
    assert!(!text.contains("SECRET"), "{text}");
}

#[tokio::test]
async fn capture_writes_op_variables_and_answer_but_no_headers() {
    let dir = std::env::temp_dir().join(format!("warp-local-capture-{}", new_uid()));
    let capture = Capture::open(&dir).unwrap();
    let token = "capture-test-secret-token";
    let (app, _) = app_with(Some(token), Some(capture));
    let bearer = format!("Bearer {token}");
    let (status, created) =
        call_with(&app, "CreateNotebook", Some(&bearer), notebook_input("captured", "captured text", None)).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, _) = call_with(&app, "NoSuchOperation", Some(&bearer), json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(dir.join("graphql.jsonl")).unwrap().permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "capture file mode {file_mode:o}");
        assert_eq!(dir_mode, 0o700, "capture directory mode {dir_mode:o}");
    }
    let text = std::fs::read_to_string(dir.join("graphql.jsonl")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[0]["op"], json!("CreateNotebook"));
    assert_eq!(lines[0]["status"], json!(200));
    assert_eq!(lines[0]["variables"]["input"]["data"], json!("captured text"));
    assert_eq!(lines[0]["response"], created);
    assert_eq!(lines[1]["op"], json!("NoSuchOperation"));
    assert_eq!(lines[1]["status"], json!(404));
    assert_eq!(lines[1]["response"], Value::Null);
    for line in &lines {
        let keys: BTreeSet<&str> = line.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, BTreeSet::from(["op", "variables", "status", "response"]));
    }
    assert!(!text.contains(token), "{text}");
    assert!(!text.to_ascii_lowercase().contains("authorization"), "{text}");
    assert!(!text.to_ascii_lowercase().contains("content-type"), "{text}");
}

#[tokio::test]
async fn upgrade_attempt_logs_header_names_but_no_token() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let token = "upgrade-test-secret-token";
    let (app, _) = app_with_token(Some(token));
    let request = Request::builder()
        .method("GET")
        .uri("/graphql/v2")
        .header("host", "127.0.0.1:8787")
        .header("upgrade", "websocket")
        .header("connection", "Upgrade")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "c2VjcmV0LWtleS12YWx1ZQ==")
        .header("sec-websocket-protocol", "graphql-transport-ws")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let status = app.clone().oneshot(request).await.unwrap().status();
    assert_eq!(status, StatusCode::NOT_FOUND);
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    let line = text.lines().find(|line| line.contains("upgrade_attempt")).unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("method=GET path=/graphql/v2"), "{line}");
    assert!(line.contains("authorization"), "{line}");
    assert!(line.contains("sec-websocket-key"), "{line}");
    assert!(line.contains(r#"sec-websocket-protocol="graphql-transport-ws""#), "{line}");
    assert!(line.contains(r#"upgrade="websocket""#), "{line}");
    assert!(!text.contains(token), "{text}");
    assert!(!text.contains("c2VjcmV0LWtleS12YWx1ZQ"), "{text}");
}
