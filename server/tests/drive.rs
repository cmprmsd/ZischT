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
use zischt_server::config::Config;
use zischt_server::drive::{is_valid_uid, new_uid, DriveStore, ObjectKind, Timestamp};
use zischt_server::http::{router, AppState, Capture};
use zischt_server::provider::Providers;

const OWNER: &str = "test_user_uid";

fn app_with_token(token: Option<&str>) -> (Router, DriveStore) {
    app_with(token, None)
}

fn app_with(token: Option<&str>, capture: Option<Capture>) -> (Router, DriveStore) {
    app_on(token, capture, DriveStore::open_in_memory().unwrap())
}

fn app_on(
    token: Option<&str>,
    capture: Option<Capture>,
    drive: DriveStore,
) -> (Router, DriveStore) {
    let token_line = token
        .map(|t| format!("token = \"{t}\"\n"))
        .unwrap_or_default();
    let text = format!(
        "{token_line}default_model = \"local/m\"\n[[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n"
    );
    let config = Config::from_toml(&text).unwrap();
    let providers = Providers::from_config(&config);
    let app = router(AppState {
        config: Arc::new(config),
        providers: Arc::new(providers),
        drive: drive.clone(),
        capture,
        hub: zischt_server::drive::hub::Hub::new(),
        helper_slots: zischt_server::helpers::Slots::new(),
    });
    (app, drive)
}

fn app() -> (Router, DriveStore) {
    app_with_token(None)
}

async fn post_raw(
    app: &Router,
    op: &str,
    auth: Option<&str>,
    body: String,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(format!("/graphql/v2?op={op}"))
        .header("content-type", "application/json");
    if let Some(auth) = auth {
        builder = builder.header("authorization", auth);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    (
        status,
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
}

/// Posts the body the terminal sends and returns the status and the JSON answer.
async fn call_with(
    app: &Router,
    op: &str,
    auth: Option<&str>,
    input: Value,
) -> (StatusCode, Value) {
    let body = json!({
        "query": "query text is never parsed",
        "variables": {"input": input, "requestContext": {"clientContext": {"version": "v0"}, "osContext": {}}},
        "operationName": op,
    });
    let (status, bytes) = post_raw(app, op, auth, body.to_string()).await;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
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
    // As the terminal's notebook pane sends it.
    json!({"aiDocumentId": null, "conversationId": null, "data": data, "entrypoint": "Unknown",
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
    assert_eq!(
        output["__typename"],
        json!("UpdatedCloudObjectsOutput"),
        "{answer}"
    );
    output
}

async fn create_notebook(app: &Router, title: &str, data: &str, folder: Option<&str>) -> Value {
    let answer = call(app, "CreateNotebook", notebook_input(title, data, folder)).await;
    let output = &answer["data"]["createNotebook"];
    assert_eq!(
        output["__typename"],
        json!("CreateNotebookOutput"),
        "{answer}"
    );
    output["notebook"].clone()
}

async fn create_folder(app: &Router, name: &str, folder: Option<&str>) -> Value {
    let answer = call(app, "CreateFolder", folder_input(name, folder)).await;
    let output = &answer["data"]["createFolder"];
    assert_eq!(
        output["__typename"],
        json!("CreateFolderOutput"),
        "{answer}"
    );
    output["folder"].clone()
}

async fn create_workflow(app: &Router, data: &str, folder: Option<&str>) -> Value {
    let answer = call(app, "CreateWorkflow", workflow_input(data, folder)).await;
    let output = &answer["data"]["createWorkflow"];
    assert_eq!(
        output["__typename"],
        json!("CreateWorkflowOutput"),
        "{answer}"
    );
    output["workflow"].clone()
}

fn uid_of(object: &Value) -> String {
    object["metadata"]["uid"].as_str().unwrap().to_owned()
}

fn assert_wire_timestamp(value: &Value) {
    let text = value
        .as_str()
        .unwrap_or_else(|| panic!("not a timestamp: {value}"));
    let b = text.as_bytes();
    assert_eq!(b.len(), 27, "{text}");
    assert!(
        text.ends_with('Z') && b[10] == b'T' && b[19] == b'.',
        "{text}"
    );
    assert_eq!(Timestamp::parse_wire(text).unwrap().to_wire(), text);
}

/// The metadata and permissions fragments for an object of the one local user.
fn assert_personal_fragments(object: &Value, parent: Option<&str>) {
    let metadata = &object["metadata"];
    let keys: BTreeSet<&str> = metadata
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let expected: BTreeSet<&str> = [
        "creatorUid",
        "currentEditorUid",
        "isWelcomeObject",
        "lastEditorUid",
        "metadataLastUpdatedTs",
        "parent",
        "revisionTs",
        "trashedTs",
        "uid",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected);
    assert!(
        is_valid_uid(metadata["uid"].as_str().unwrap()),
        "{metadata}"
    );
    assert_eq!(metadata["creatorUid"], json!(OWNER));
    assert_eq!(metadata["lastEditorUid"], json!(OWNER));
    // A notebook is created held by its creator (Task 6 finding 22); nothing else is held.
    let expected_editor = if object.get("title").is_some() {
        json!(OWNER)
    } else {
        Value::Null
    };
    assert_eq!(metadata["currentEditorUid"], expected_editor, "{metadata}");
    assert_eq!(metadata["isWelcomeObject"], json!(false));
    assert_eq!(metadata["trashedTs"], Value::Null);
    assert_wire_timestamp(&metadata["revisionTs"]);
    assert_wire_timestamp(&metadata["metadataLastUpdatedTs"]);
    match parent {
        None => assert_eq!(
            metadata["parent"],
            json!({"__typename": "Space", "uid": OWNER, "type": "User"})
        ),
        Some(folder) => assert_eq!(
            metadata["parent"],
            json!({"__typename": "FolderContainer", "folderUid": folder})
        ),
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
    output[list]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default()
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
    let answer = call(
        &app,
        "CreateNotebook",
        notebook_input("My notebook", "# body", None),
    )
    .await;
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
    assert_eq!(
        listed(&polled, "folders")[0]["metadata"]["revisionTs"],
        folder["metadata"]["revisionTs"]
    );
    assert_eq!(listed(&polled, "notebooks"), vec![&child]);
}

#[tokio::test]
async fn created_generic_string_object_comes_back_in_the_next_poll() {
    let (app, _) = app();
    let model = r#"{"title":"dev","description":null,"vars":[]}"#;
    let answer = call(
        &app,
        "CreateGenericStringObject",
        gso_input(&client_id(1), "JsonEnvVarCollection", model, None),
    )
    .await;
    let output = &answer["data"]["createGenericStringObject"];
    assert_eq!(
        output["__typename"],
        json!("CreateGenericStringObjectOutput")
    );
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
    // permissionsTs is not compared: see null_permissions_ts_alone_does_not_return_an_object.
    for field in ["revisionTs", "metadataTs"] {
        for value in [json!(old), Value::Null] {
            if field == "revisionTs" && value.is_null() {
                continue;
            }
            let mut entry = versions(&notebook);
            entry[field] = value.clone();
            let polled = poll(&app, poll_input(false, vec![entry])).await;
            assert_eq!(
                listed(&polled, "notebooks"),
                vec![&notebook],
                "{field} = {value}"
            );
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
    store
        .insert_tombstone(&gone, ObjectKind::Workflow)
        .await
        .unwrap();
    let entry = json!({"actionsTs": null, "metadataTs": null, "permissionsTs": null,
                       "revisionTs": "2026-01-01T00:00:00.000000Z", "uid": gone});
    // Listed as a notebook although the tombstone says workflow: the list it came in decides.
    let polled = poll(
        &app,
        poll_input(
            false,
            vec![
                entry.clone(),
                json!({"actionsTs": null,
        "metadataTs": null, "permissionsTs": null, "revisionTs": "2026-01-01T00:00:00.000000Z",
        "uid": new_uid()}),
            ],
        ),
    )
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
    let answer = call(
        &app,
        "UpdateNotebook",
        json!({"data": "second text", "revisionTs": stale, "title": "New", "uid": uid}),
    )
    .await;
    let output = &answer["data"]["updateNotebook"];
    assert_eq!(
        output["__typename"],
        json!("UpdateNotebookOutput"),
        "{answer}"
    );
    assert_eq!(
        output["update"]["__typename"],
        json!("NotebookUpdateRejected")
    );
    assert_eq!(output["update"]["conflictingNotebook"], notebook);
    assert_eq!(
        output["update"]["revisionTs"],
        notebook["metadata"]["revisionTs"]
    );
    let stored = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(
        (stored.title.as_deref(), stored.data.as_str()),
        (Some("Title"), "first text")
    );

    let workflow = create_workflow(&app, r#"{"name":"a","command":"a"}"#, None).await;
    let answer = call(&app, "UpdateWorkflow",
        json!({"data": r#"{"name":"b","command":"b"}"#, "revisionTs": stale, "uid": uid_of(&workflow)})).await;
    let update = &answer["data"]["updateWorkflow"]["update"];
    assert_eq!(
        update["__typename"],
        json!("WorkflowUpdateRejected"),
        "{answer}"
    );
    assert_eq!(update["conflictingWorkflow"], workflow);

    let model = r#"{"title":"dev","description":null,"vars":[]}"#;
    let created = call(
        &app,
        "CreateGenericStringObject",
        gso_input(&client_id(1), "JsonEnvVarCollection", model, None),
    )
    .await;
    let object = created["data"]["createGenericStringObject"]["genericStringObject"].clone();
    let answer = call(
        &app,
        "UpdateGenericStringObject",
        json!({"revisionTs": stale, "serializedModel": "{}", "uid": uid_of(&object)}),
    )
    .await;
    let update = &answer["data"]["updateGenericStringObject"]["update"];
    assert_eq!(
        update["__typename"],
        json!("GenericStringObjectUpdateRejected"),
        "{answer}"
    );
    assert_eq!(update["conflictingGenericStringObject"], object);
    assert_eq!(update["revisionTs"], object["metadata"]["revisionTs"]);
}

#[tokio::test]
async fn retried_update_with_identical_content_is_not_a_conflict() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "Title", "first text", None).await;
    let uid = uid_of(&notebook);
    let save = json!({"data": "second text", "revisionTs": notebook["metadata"]["revisionTs"], "title": "New",
                      "uid": uid});
    let first = call(&app, "UpdateNotebook", save.clone()).await;
    assert_eq!(
        first["data"]["updateNotebook"]["update"]["__typename"],
        json!("ObjectUpdateSuccess"),
        "{first}"
    );
    let stored = store.get(&uid).await.unwrap().unwrap();
    // The first answer was lost: the same save comes again with the old revision.
    let retried = call(&app, "UpdateNotebook", save).await;
    let update = &retried["data"]["updateNotebook"]["update"];
    assert_eq!(
        update["__typename"],
        json!("ObjectUpdateSuccess"),
        "{retried}"
    );
    assert_eq!(update["revisionTs"], json!(stored.revision.to_wire()));
    assert_eq!(store.get(&uid).await.unwrap().unwrap(), stored);

    let workflow = create_workflow(&app, r#"{"name":"a","command":"a"}"#, None).await;
    let save = json!({"data": r#"{"name":"b","command":"b"}"#, "revisionTs": workflow["metadata"]["revisionTs"],
                      "uid": uid_of(&workflow)});
    call(&app, "UpdateWorkflow", save.clone()).await;
    let retried = call(&app, "UpdateWorkflow", save).await;
    assert_eq!(
        retried["data"]["updateWorkflow"]["update"]["__typename"],
        json!("ObjectUpdateSuccess"),
        "{retried}"
    );
}

#[tokio::test]
async fn current_or_null_revision_is_accepted_with_a_new_revision() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "Title", "one", None).await;
    let uid = uid_of(&notebook);
    let answer = call(
        &app,
        "UpdateNotebook",
        json!({"data": "two", "revisionTs": notebook["metadata"]["revisionTs"],
        "title": "Title 2", "uid": uid}),
    )
    .await;
    let output = &answer["data"]["updateNotebook"];
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let update = &output["update"];
    assert_eq!(
        update["__typename"],
        json!("ObjectUpdateSuccess"),
        "{answer}"
    );
    assert_eq!(update["lastEditorUid"], json!(OWNER));
    assert_wire_timestamp(&update["revisionTs"]);
    let stored = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(update["revisionTs"], json!(stored.revision.to_wire()));
    assert!(stored.revision.to_wire() != notebook["metadata"]["revisionTs"].as_str().unwrap());
    assert_eq!(
        (stored.title.as_deref(), stored.data.as_str()),
        (Some("Title 2"), "two")
    );

    // ops §3.6: JsonPreference updates carry no revision and always win.
    let created = call(
        &app,
        "CreateGenericStringObject",
        gso_input(
            &client_id(2),
            "JsonPreference",
            r#"{"storage_key":"FontSize","value":13.0,"platform":"Global"}"#,
            Some("Global_FontSize"),
        ),
    )
    .await;
    let gso_uid = uid_of(&created["data"]["createGenericStringObject"]["genericStringObject"]);
    let model = r#"{"storage_key":"FontSize","value":14.0,"platform":"Global"}"#;
    let answer = call(
        &app,
        "UpdateGenericStringObject",
        json!({"revisionTs": null, "serializedModel": model, "uid": gso_uid}),
    )
    .await;
    assert_eq!(
        answer["data"]["updateGenericStringObject"]["update"]["__typename"],
        json!("ObjectUpdateSuccess")
    );
    assert_eq!(store.get(&gso_uid).await.unwrap().unwrap().data, model);

    // ops §3.5: folders are renamed without a revision; `update` has no typename.
    let folder = create_folder(&app, "Old", None).await;
    let answer = call(
        &app,
        "UpdateFolder",
        json!({"name": "New", "uid": uid_of(&folder)}),
    )
    .await;
    let output = &answer["data"]["updateFolder"];
    assert_eq!(
        output["__typename"],
        json!("UpdateFolderOutput"),
        "{answer}"
    );
    let stored = store.get(&uid_of(&folder)).await.unwrap().unwrap();
    assert_eq!(
        output["update"],
        json!({"lastEditorUid": OWNER, "revisionTs": stored.revision.to_wire()})
    );
    assert_eq!(stored.title.as_deref(), Some("New"));
}

fn assert_user_facing_error(output: &Value) {
    assert_eq!(output["__typename"], json!("UserFacingError"), "{output}");
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let error = &output["error"];
    assert!(
        error["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{output}"
    );
    assert_eq!(error["__typename"], json!("PlatformError"), "{output}");
    let info = &error["info"];
    for key in [
        "errorMessage",
        "code",
        "httpStatus",
        "userFacingMessages",
        "retryable",
        "isUserError",
        "metadata",
        "metricsCategory",
    ] {
        assert!(!info[key].is_null(), "info.{key} missing: {output}");
    }
}

#[tokio::test]
async fn update_of_a_missing_object_is_a_user_facing_error() {
    let (app, store) = app();
    let ts = "2026-01-01T00:00:00.000000Z";
    let cases = [
        (
            "UpdateNotebook",
            "updateNotebook",
            json!({"data": "x", "revisionTs": ts, "title": "t", "uid": new_uid()}),
        ),
        (
            "UpdateWorkflow",
            "updateWorkflow",
            json!({"data": "{}", "revisionTs": ts, "uid": new_uid()}),
        ),
        (
            "UpdateFolder",
            "updateFolder",
            json!({"name": "n", "uid": new_uid()}),
        ),
        (
            "UpdateGenericStringObject",
            "updateGenericStringObject",
            json!({"revisionTs": null, "serializedModel": "{}", "uid": new_uid()}),
        ),
    ];
    for (op, field, input) in cases {
        let answer = call(&app, op, input).await;
        assert_user_facing_error(&answer["data"][field]);
    }
    // An object of another kind under that uid is just as missing.
    let notebook = create_notebook(&app, "A", "a", None).await;
    let answer = call(
        &app,
        "UpdateWorkflow",
        json!({"data": "{}", "revisionTs": null, "uid": uid_of(&notebook)}),
    )
    .await;
    assert_user_facing_error(&answer["data"]["updateWorkflow"]);
    assert_eq!(
        store.get(&uid_of(&notebook)).await.unwrap().unwrap().data,
        "a"
    );
}

// ---------------------------------------------------------------- creates

#[tokio::test]
async fn repeated_create_with_the_same_client_id_returns_the_first_object() {
    let (app, store) = app();
    let input = gso_input(
        &client_id(7),
        "JsonAIExecutionProfile",
        r#"{"name":"p"}"#,
        Some("default"),
    );
    let first = call(&app, "CreateGenericStringObject", input.clone()).await;
    let second = call(&app, "CreateGenericStringObject", input).await;
    assert_eq!(first, second);
    assert_eq!(
        second["data"]["createGenericStringObject"]["__typename"],
        json!("CreateGenericStringObjectOutput")
    );
    assert_eq!(store.all().await.unwrap().len(), 1);

    let bulk = json!({"genericStringObjects": {"objects": [
        gso(&client_id(7), "JsonAIExecutionProfile", r#"{"name":"p"}"#, Some("default"))], "owner": owner()}});
    let answer = call(&app, "BulkCreateObjects", bulk).await;
    let objects = &answer["data"]["bulkCreateObjects"]["genericStringObjects"]["objects"];
    assert_eq!(
        objects[0]["genericStringObject"],
        first["data"]["createGenericStringObject"]["genericStringObject"]
    );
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
            gso(
                id,
                "JsonPreference",
                &model,
                Some(&format!("Global_Key{i}")),
            )
        })
        .collect();
    let answer = call(
        &app,
        "BulkCreateObjects",
        json!({"genericStringObjects": {"objects": objects, "owner": owner()}}),
    )
    .await;
    let output = &answer["data"]["bulkCreateObjects"];
    assert_eq!(
        output["__typename"],
        json!("BulkCreateObjectsOutput"),
        "{answer}"
    );
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let created = output["genericStringObjects"]["objects"]
        .as_array()
        .unwrap();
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
    call(
        &app,
        "CreateGenericStringObject",
        gso_input(
            &client_id(1),
            "JsonPreference",
            model,
            Some("Global_FontSize"),
        ),
    )
    .await;
    let answer = call(
        &app,
        "CreateGenericStringObject",
        gso_input(
            &client_id(2),
            "JsonPreference",
            model,
            Some("Global_FontSize"),
        ),
    )
    .await;
    let output = &answer["data"]["createGenericStringObject"];
    assert_eq!(output["__typename"], json!("UserFacingError"), "{answer}");
    assert_eq!(
        output["error"]["__typename"],
        json!("GenericStringObjectUniqueKeyConflict")
    );
    assert!(output["error"]["message"]
        .as_str()
        .is_some_and(|m| !m.is_empty()));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    assert_eq!(store.all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn bulk_create_with_one_conflict_creates_nothing() {
    let (app, store) = app();
    let model = r#"{"storage_key":"FontSize","value":13.0,"platform":"Global"}"#;
    call(
        &app,
        "CreateGenericStringObject",
        gso_input(
            &client_id(1),
            "JsonPreference",
            model,
            Some("Global_FontSize"),
        ),
    )
    .await;
    let objects = json!([
        gso(
            &client_id(2),
            "JsonPreference",
            "{\"a\":1}",
            Some("Global_A")
        ),
        gso(
            &client_id(3),
            "JsonPreference",
            model,
            Some("Global_FontSize")
        ),
        gso(
            &client_id(4),
            "JsonPreference",
            "{\"b\":1}",
            Some("Global_B")
        ),
    ]);
    let answer = call(
        &app,
        "BulkCreateObjects",
        json!({"genericStringObjects": {"objects": objects, "owner": owner()}}),
    )
    .await;
    let output = &answer["data"]["bulkCreateObjects"];
    assert_eq!(output["__typename"], json!("UserFacingError"), "{answer}");
    assert_eq!(
        output["error"]["__typename"],
        json!("GenericStringObjectUniqueKeyConflict")
    );
    assert_eq!(store.all().await.unwrap().len(), 1);
}

#[tokio::test]
async fn create_in_a_missing_folder_is_a_user_facing_error() {
    let (app, store) = app();
    let missing = new_uid();
    let answer = call(
        &app,
        "CreateNotebook",
        notebook_input("T", "x", Some(&missing)),
    )
    .await;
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
    assert_eq!(
        output["error"]["message"],
        json!("Not available on this server.")
    );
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
    let deep_entry = object["descendants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| uid_of(d) == uid_of(&deep))
        .unwrap();
    let mut without_typename = deep_entry.clone();
    without_typename
        .as_object_mut()
        .unwrap()
        .remove("__typename");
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
    assert_eq!(
        answer,
        json!({"data":{"getCloudEnvironments":{"__typename":"GetCloudEnvironmentsOutput",
        "cloudEnvironments":[],"responseContext":{"serverVersion":null}}}})
    );
}

#[tokio::test]
async fn workspace_metadata_reports_no_workspace_and_no_team() {
    let (app, _) = app();
    let body = json!({"query": "q", "variables": {"requestContext": {}}, "operationName": "GetWorkspacesMetadataForUser"});
    let (status, bytes) =
        post_raw(&app, "GetWorkspacesMetadataForUser", None, body.to_string()).await;
    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_slice(&bytes).unwrap();
    let user = &answer["data"]["user"];
    assert_eq!(user["__typename"], json!("UserOutput"));
    assert_eq!(user["user"]["workspaces"], json!([]));
    assert_eq!(user["user"]["discoverableTeams"], json!([]));
    assert_eq!(
        user["user"]["aiCreditAvailability"]["available"],
        json!(true)
    );
    // Usage in dollars, and nothing to buy.
    assert_eq!(
        user["user"]["billingMetadata"],
        json!({"tier": {"chargeUnit": "CENTS", "purchaseAddOnCreditsPolicy": null}})
    );
    assert_eq!(
        answer["data"]["pricingInfo"],
        json!({"__typename": "PricingInfoUnavailable"})
    );
    assert!(!answer.to_string().contains("Team\""), "{answer}");
}

// ---------------------------------------------------------------- trash, move, delete

async fn create_gso(app: &Router, client: &str, key: Option<&str>, folder: Option<&str>) -> Value {
    let mut input = gso_input(
        client,
        "JsonEnvVarCollection",
        r#"{"title":"dev","description":null,"vars":[]}"#,
        key,
    );
    input["genericStringObject"]["initialFolderId"] = json!(folder);
    let answer = call(app, "CreateGenericStringObject", input).await;
    let output = &answer["data"]["createGenericStringObject"];
    assert_eq!(
        output["__typename"],
        json!("CreateGenericStringObjectOutput"),
        "{answer}"
    );
    output["genericStringObject"].clone()
}

async fn trash(app: &Router, uid: &str) {
    let answer = call(app, "TrashObject", json!({"uid": uid})).await;
    assert_eq!(
        answer,
        json!({"data": {"trashObject": {"__typename": "TrashObjectOutput", "success": true,
        "responseContext": {"serverVersion": null}}}})
    );
}

async fn untrash(app: &Router, uid: &str) -> Value {
    let answer = call(app, "UntrashObject", json!({"uid": uid})).await;
    let output = &answer["data"]["untrashObject"];
    assert_eq!(
        output["__typename"],
        json!("UntrashObjectOutput"),
        "{answer}"
    );
    assert_eq!(output["success"], json!(true));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    output["metadata"].clone()
}

async fn delete(app: &Router, uid: &str) -> Vec<String> {
    let answer = call(app, "DeleteObject", json!({"uid": uid})).await;
    let output = &answer["data"]["deleteObject"];
    assert_eq!(
        output["__typename"],
        json!("DeleteObjectOutput"),
        "{answer}"
    );
    assert_eq!(output["success"], json!(true));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    output["deletedUids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap().to_owned())
        .collect()
}

fn move_input(uid: &str, folder: Option<&str>, kind: &str) -> Value {
    json!({"newFolderUid": folder, "newOwner": owner(), "objectType": kind, "uid": uid})
}

fn sorted(mut uids: Vec<String>) -> Vec<String> {
    uids.sort();
    uids
}

/// The metadata fragment as the store now has it.
async fn stored_metadata(app: &Router, uid: &str) -> Value {
    let answer = call(app, "GetCloudObject", json!({"uid": uid})).await;
    let object = &answer["data"]["cloudObject"]["object"];
    match object.get("folder") {
        Some(folder) => folder["metadata"].clone(),
        None => object["metadata"].clone(),
    }
}

#[tokio::test]
async fn trash_sets_trashed_ts_and_bumps_only_the_metadata_timestamp() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "T", "t", None).await;
    let uid = uid_of(&notebook);
    let before = store.get(&uid).await.unwrap().unwrap();
    trash(&app, &uid).await;
    let after = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(after.revision, before.revision);
    assert!(after.metadata_ts > before.metadata_ts);
    let trashed = after.trashed_ts.expect("trashed_ts is set");
    assert!(trashed > before.metadata_ts);
    assert_eq!(
        (after.title.as_deref(), after.data.as_str(), &after.parent),
        (Some("T"), "t", &None)
    );

    let polled = poll(&app, poll_input(false, vec![versions(&notebook)])).await;
    let returned = listed(&polled, "notebooks");
    assert_eq!(returned.len(), 1, "{polled}");
    let metadata = &returned[0]["metadata"];
    assert_eq!(metadata["trashedTs"], json!(trashed.to_wire()));
    assert_eq!(metadata["revisionTs"], notebook["metadata"]["revisionTs"]);
    assert_eq!(
        metadata["metadataLastUpdatedTs"],
        json!(after.metadata_ts.to_wire())
    );

    // Trashing again changes nothing.
    trash(&app, &uid).await;
    assert_eq!(store.get(&uid).await.unwrap().unwrap(), after);
}

#[tokio::test]
async fn trashed_objects_are_still_returned_by_polls() {
    let (app, _) = app();
    let workflow = create_workflow(&app, r#"{"name":"w","command":"w"}"#, None).await;
    trash(&app, &uid_of(&workflow)).await;
    let polled = poll(&app, poll_input(true, vec![])).await;
    let returned = listed(&polled, "workflows");
    assert_eq!(returned.len(), 1, "{polled}");
    assert_wire_timestamp(&returned[0]["metadata"]["trashedTs"]);
    assert_eq!(returned[0]["data"], workflow["data"]);
}

#[tokio::test]
async fn untrash_clears_it_and_returns_the_metadata() {
    let (app, store) = app();
    let folder = create_folder(&app, "F", None).await;
    let notebook = create_notebook(&app, "N", "n", Some(&uid_of(&folder))).await;
    let uid = uid_of(&notebook);
    trash(&app, &uid).await;
    let trashed = store.get(&uid).await.unwrap().unwrap();
    let metadata = untrash(&app, &uid).await;
    let restored = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(restored.trashed_ts, None);
    assert_eq!(restored.revision, trashed.revision);
    assert!(restored.metadata_ts > trashed.metadata_ts);
    assert_eq!(restored.parent, Some(uid_of(&folder)));
    let mut object = notebook.clone();
    object["metadata"] = metadata.clone();
    assert_personal_fragments(&object, Some(&uid_of(&folder)));
    assert_eq!(metadata["trashedTs"], Value::Null);
    assert_eq!(
        metadata["metadataLastUpdatedTs"],
        json!(restored.metadata_ts.to_wire())
    );
    assert_eq!(metadata, stored_metadata(&app, &uid).await);
}

#[tokio::test]
async fn move_changes_parent_and_metadata_timestamp() {
    let (app, store) = app();
    let folder = create_folder(&app, "F", None).await;
    let notebook = create_notebook(&app, "N", "n", None).await;
    let uid = uid_of(&notebook);
    let before = store.get(&uid).await.unwrap().unwrap();
    let answer = call(
        &app,
        "MoveObject",
        move_input(&uid, Some(&uid_of(&folder)), "Notebook"),
    )
    .await;
    let output = &answer["data"]["moveObject"];
    assert_eq!(output["__typename"], json!("MoveObjectOutput"), "{answer}");
    assert_eq!(output["success"], json!(true));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let moved = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(moved.parent, Some(uid_of(&folder)));
    assert_eq!(moved.revision, before.revision);
    assert!(moved.metadata_ts > before.metadata_ts);
    assert_eq!(
        output["metadata"]["parent"],
        json!({"__typename": "FolderContainer", "folderUid": uid_of(&folder)})
    );
    assert_eq!(
        output["metadata"]["metadataLastUpdatedTs"],
        json!(moved.metadata_ts.to_wire())
    );

    // The client does not apply the returned metadata (ops §4.1): the next poll must return it.
    let polled = poll(&app, poll_input(false, vec![versions(&notebook)])).await;
    assert_eq!(
        listed(&polled, "notebooks")[0]["metadata"],
        output["metadata"]
    );

    let answer = call(&app, "MoveObject", move_input(&uid, None, "Notebook")).await;
    assert_eq!(
        answer["data"]["moveObject"]["metadata"]["parent"],
        json!({"__typename": "Space", "uid": OWNER, "type": "User"})
    );
    let back = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(back.parent, None);
    assert!(back.metadata_ts > moved.metadata_ts);
}

#[tokio::test]
async fn moving_a_folder_into_its_own_descendant_is_a_user_facing_error() {
    let (app, store) = app();
    let top = create_folder(&app, "Top", None).await;
    let sub = create_folder(&app, "Sub", Some(&uid_of(&top))).await;
    let deep = create_folder(&app, "Deep", Some(&uid_of(&sub))).await;
    let before = store.all().await.unwrap();
    for target in [&deep, &sub, &top] {
        let answer = call(
            &app,
            "MoveObject",
            move_input(&uid_of(&top), Some(&uid_of(target)), "Folder"),
        )
        .await;
        assert_user_facing_error(&answer["data"]["moveObject"]);
    }
    assert_eq!(store.all().await.unwrap(), before);
}

#[tokio::test]
async fn move_to_a_missing_folder_is_a_user_facing_error() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "N", "n", None).await;
    let other = create_notebook(&app, "Other", "o", None).await;
    let before = store.all().await.unwrap();
    // A uid nobody has, and a uid that is not a folder.
    for target in [new_uid(), uid_of(&other)] {
        let answer = call(
            &app,
            "MoveObject",
            move_input(&uid_of(&notebook), Some(&target), "Notebook"),
        )
        .await;
        assert_user_facing_error(&answer["data"]["moveObject"]);
    }
    // Moving an object the store does not have.
    let answer = call(&app, "MoveObject", move_input(&new_uid(), None, "Notebook")).await;
    assert_user_facing_error(&answer["data"]["moveObject"]);
    assert_eq!(store.all().await.unwrap(), before);
}

#[tokio::test]
async fn deleting_a_folder_lists_every_descendant() {
    let (app, store) = app();
    let top = create_folder(&app, "Top", None).await;
    let sub = create_folder(&app, "Sub", Some(&uid_of(&top))).await;
    let deep = create_folder(&app, "Deep", Some(&uid_of(&sub))).await;
    let notebook = create_notebook(&app, "N", "n", Some(&uid_of(&sub))).await;
    let workflow =
        create_workflow(&app, r#"{"name":"w","command":"w"}"#, Some(&uid_of(&top))).await;
    let gso = create_gso(&app, &client_id(1), None, Some(&uid_of(&deep))).await;
    let deep_notebook = create_notebook(&app, "D", "d", Some(&uid_of(&deep))).await;
    let elsewhere = create_notebook(&app, "Elsewhere", "e", None).await;
    let outside_folder = create_folder(&app, "Outside", None).await;
    // A trashed child goes too.
    trash(&app, &uid_of(&deep_notebook)).await;

    let deleted = delete(&app, &uid_of(&top)).await;
    let gone = [
        &top,
        &sub,
        &deep,
        &notebook,
        &workflow,
        &gso,
        &deep_notebook,
    ];
    let expected: Vec<String> = gone.iter().map(|o| uid_of(o)).collect();
    assert_eq!(sorted(deleted), sorted(expected.clone()));
    for uid in &expected {
        assert_eq!(
            store.get(uid).await.unwrap(),
            None,
            "{uid} is left in the store"
        );
    }
    let remaining: Vec<String> = store
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.uid)
        .collect();
    assert_eq!(
        sorted(remaining),
        sorted(vec![uid_of(&elsewhere), uid_of(&outside_folder)])
    );
    let tombstoned = store.tombstoned(expected.clone()).await.unwrap();
    assert_eq!(tombstoned.len(), expected.len());

    // A terminal that still holds them hears that each one is gone, in the list it sent it in.
    let input = json!({"folders": [versions(&top), versions(&sub), versions(&deep), versions(&outside_folder)],
                       "forceRefresh": false, "genericStringObjects": [versions(&gso)],
                       "notebooks": [versions(&notebook), versions(&deep_notebook), versions(&elsewhere)],
                       "workflows": [versions(&workflow)]});
    let polled = poll(&app, input).await;
    let list = |key: &str| -> Vec<String> {
        sorted(
            polled["deletedObjectUids"][key]
                .as_array()
                .map(|a| a.iter().map(|u| u.as_str().unwrap().to_owned()).collect())
                .unwrap_or_default(),
        )
    };
    assert_eq!(
        list("folderUids"),
        sorted(vec![uid_of(&top), uid_of(&sub), uid_of(&deep)])
    );
    assert_eq!(list("genericStringObjectUids"), vec![uid_of(&gso)]);
    assert_eq!(
        list("notebookUids"),
        sorted(vec![uid_of(&notebook), uid_of(&deep_notebook)])
    );
    assert_eq!(list("workflowUids"), vec![uid_of(&workflow)]);
    for kind in ["folders", "notebooks", "workflows", "genericStringObjects"] {
        assert_eq!(polled[kind], Value::Null, "{kind}: {polled}");
    }
}

#[tokio::test]
async fn empty_trash_deletes_trashed_objects_and_their_descendants_only() {
    let (app, store) = app();
    // Trashed folder with an untrashed child and grandchild: all three go.
    let trashed_folder = create_folder(&app, "Trashed", None).await;
    let child = create_folder(&app, "Child", Some(&uid_of(&trashed_folder))).await;
    let grandchild =
        create_workflow(&app, r#"{"name":"g","command":"g"}"#, Some(&uid_of(&child))).await;
    trash(&app, &uid_of(&trashed_folder)).await;
    // A trashed notebook at the root goes.
    let trashed_notebook = create_notebook(&app, "Gone", "g", None).await;
    trash(&app, &uid_of(&trashed_notebook)).await;
    // A kept folder whose trashed child goes, while the folder and its other child stay.
    let kept_folder = create_folder(&app, "Kept", None).await;
    let trashed_inside = create_notebook(&app, "In", "i", Some(&uid_of(&kept_folder))).await;
    trash(&app, &uid_of(&trashed_inside)).await;
    let kept_inside = create_notebook(&app, "Stays", "s", Some(&uid_of(&kept_folder))).await;
    let kept = create_notebook(&app, "Kept", "k", None).await;

    let answer = call(&app, "EmptyTrash", json!({"owner": owner()})).await;
    let output = &answer["data"]["emptyTrash"];
    assert_eq!(output["__typename"], json!("EmptyTrashOutput"), "{answer}");
    assert_eq!(output["success"], json!(true));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    let deleted: Vec<String> = output["deletedUids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u.as_str().unwrap().to_owned())
        .collect();
    let expected: Vec<String> = [
        &trashed_folder,
        &child,
        &grandchild,
        &trashed_notebook,
        &trashed_inside,
    ]
    .iter()
    .map(|o| uid_of(o))
    .collect();
    assert_eq!(sorted(deleted), sorted(expected.clone()));
    let remaining: Vec<String> = store
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|o| o.uid)
        .collect();
    assert_eq!(
        sorted(remaining),
        sorted(vec![
            uid_of(&kept_folder),
            uid_of(&kept_inside),
            uid_of(&kept)
        ])
    );
    assert_eq!(
        store.tombstoned(expected.clone()).await.unwrap().len(),
        expected.len()
    );

    // An empty trash empties to an empty list.
    let answer = call(&app, "EmptyTrash", json!({"owner": owner()})).await;
    assert_eq!(answer["data"]["emptyTrash"]["deletedUids"], json!([]));
}

#[tokio::test]
async fn delete_of_a_missing_uid_succeeds_with_that_uid() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "N", "n", None).await;
    let uid = uid_of(&notebook);
    assert_eq!(delete(&app, &uid).await, vec![uid.clone()]);
    // The answer to the first delete was lost: the repeated delete still removes it from the terminal.
    assert_eq!(delete(&app, &uid).await, vec![uid.clone()]);
    let never = new_uid();
    assert_eq!(delete(&app, &never).await, vec![never.clone()]);
    // A uid the store never had gets no tombstone: no other terminal is told to delete it.
    assert!(store.tombstoned(vec![never]).await.unwrap().is_empty());
}

#[tokio::test]
async fn untrash_under_a_trashed_parent_moves_the_object_to_the_root() {
    let (app, store) = app();
    let folder = create_folder(&app, "F", None).await;
    let notebook = create_notebook(&app, "N", "n", Some(&uid_of(&folder))).await;
    trash(&app, &uid_of(&notebook)).await;
    trash(&app, &uid_of(&folder)).await;
    let metadata = untrash(&app, &uid_of(&notebook)).await;
    assert_eq!(
        metadata["parent"],
        json!({"__typename": "Space", "uid": OWNER, "type": "User"})
    );
    assert_eq!(
        store.get(&uid_of(&notebook)).await.unwrap().unwrap().parent,
        None
    );
    // The folder itself stays trashed.
    assert!(store
        .get(&uid_of(&folder))
        .await
        .unwrap()
        .unwrap()
        .trashed_ts
        .is_some());
}

// ---------------------------------------------------------------- edit access, actions

#[tokio::test]
async fn grab_sets_the_current_editor_and_give_up_clears_it() {
    let (app, store) = app();
    let notebook = create_notebook(&app, "N", "n", None).await;
    let uid = uid_of(&notebook);
    // Created held by its creator (one hold); the creator's give-up releases it.
    assert_eq!(notebook["metadata"]["currentEditorUid"], json!(OWNER));
    let answer = call(&app, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    assert_eq!(
        answer["data"]["giveUpNotebookEditAccess"]["metadata"]["currentEditorUid"],
        Value::Null
    );
    let before = store.get(&uid).await.unwrap().unwrap();
    assert!(!before.current_editor);

    let answer = call(&app, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    let output = &answer["data"]["grabNotebookEditAccess"];
    assert_eq!(
        output["__typename"],
        json!("UpdateNotebookEditAccessOutput"),
        "{answer}"
    );
    assert_eq!(output["accepted"], json!(true));
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    assert_eq!(output["metadata"]["currentEditorUid"], json!(OWNER));
    let grabbed = store.get(&uid).await.unwrap().unwrap();
    assert!(grabbed.current_editor);
    assert_eq!(grabbed.revision, before.revision);
    assert!(grabbed.metadata_ts > before.metadata_ts);
    assert_eq!(
        output["metadata"]["metadataLastUpdatedTs"],
        json!(grabbed.metadata_ts.to_wire())
    );
    assert_eq!(
        output["metadata"]["revisionTs"],
        notebook["metadata"]["revisionTs"]
    );

    // A second grab (another terminal, or a new session of one, finding 7) changes
    // nothing stored, but is counted (Task 6 finding 22).
    let again = call(&app, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    assert_eq!(
        again["data"]["grabNotebookEditAccess"]["metadata"],
        output["metadata"]
    );
    assert_eq!(store.get(&uid).await.unwrap().unwrap(), grabbed);

    // The first give-up leaves the other hold: the giver is told it no longer
    // edits, the store keeps the notebook held.
    let answer = call(&app, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    let output = &answer["data"]["giveUpNotebookEditAccess"];
    assert_eq!(
        output["metadata"]["currentEditorUid"],
        Value::Null,
        "{answer}"
    );
    assert_eq!(
        output["metadata"]["metadataLastUpdatedTs"],
        json!(grabbed.metadata_ts.to_wire())
    );
    assert_eq!(store.get(&uid).await.unwrap().unwrap(), grabbed);

    let answer = call(&app, "GiveUpNotebookEditAccess", json!({"uid": uid})).await;
    let output = &answer["data"]["giveUpNotebookEditAccess"];
    assert_eq!(
        output["__typename"],
        json!("UpdateNotebookEditAccessOutput"),
        "{answer}"
    );
    assert_eq!(output["metadata"]["currentEditorUid"], Value::Null);
    let released = store.get(&uid).await.unwrap().unwrap();
    assert!(!released.current_editor);
    assert_eq!(released.revision, before.revision);
    assert!(released.metadata_ts > grabbed.metadata_ts);

    // Only notebooks have an edit lock; a missing uid is an error.
    let workflow = create_workflow(&app, r#"{"name":"w","command":"w"}"#, None).await;
    for target in [uid_of(&workflow), new_uid()] {
        let answer = call(&app, "GrabNotebookEditAccess", json!({"uid": target})).await;
        assert_user_facing_error(&answer["data"]["grabNotebookEditAccess"]);
    }
}

async fn record_action(app: &Router, uid: &str, ts: &str) -> Value {
    let answer = call(
        app,
        "RecordObjectAction",
        json!({"action": "EXECUTED", "jsonData": null, "timestamp": ts, "uid": uid}),
    )
    .await;
    let output = &answer["data"]["recordObjectAction"];
    assert_eq!(
        output["__typename"],
        json!("RecordObjectActionOutput"),
        "{answer}"
    );
    assert_eq!(output["responseContext"], json!({"serverVersion": null}));
    output["history"].clone()
}

#[tokio::test]
async fn record_action_returns_a_history_with_a_processed_timestamp() {
    let (app, store) = app();
    let workflow = create_workflow(&app, r#"{"name":"w","command":"w"}"#, None).await;
    let uid = uid_of(&workflow);
    let before = store.get(&uid).await.unwrap().unwrap();
    // chrono sends three fraction digits when the last three are zero (finding 2).
    let history = record_action(&app, &uid, "2026-12-20T10:05:59.120Z").await;
    assert_eq!(history["uid"], json!(uid));
    assert_eq!(history["objectType"], json!("Workflow"));
    assert_eq!(
        history["latestTimestamp"],
        json!("2026-12-20T10:05:59.120000Z")
    );
    assert_wire_timestamp(&history["latestProcessedAtTimestamp"]);
    let processed =
        Timestamp::parse_wire(history["latestProcessedAtTimestamp"].as_str().unwrap()).unwrap();
    assert!(processed > before.metadata_ts);
    assert_eq!(
        history["actions"],
        json!([{"__typename": "SingleAction", "actionType": "EXECUTED",
        "processedAtTimestamp": processed.to_wire(), "timestamp": "2026-12-20T10:05:59.120000Z"}])
    );
    // Recording an action changes neither content nor metadata.
    let after = store.get(&uid).await.unwrap().unwrap();
    assert_eq!(
        (after.revision, after.metadata_ts),
        (before.revision, before.metadata_ts)
    );

    let second = record_action(&app, &uid, "2026-12-20T10:06:00.000001Z").await;
    assert_eq!(second["actions"].as_array().unwrap().len(), 2);
    assert!(
        second["latestProcessedAtTimestamp"].as_str()
            > history["latestProcessedAtTimestamp"].as_str()
    );

    let answer = call(&app, "RecordObjectAction",
        json!({"action": "EXECUTED", "jsonData": null, "timestamp": "2026-12-20T10:05:59.120Z", "uid": new_uid()})).await;
    assert_user_facing_error(&answer["data"]["recordObjectAction"]);
}

#[tokio::test]
async fn poll_returns_action_history_when_actions_ts_differs() {
    let (app, _) = app();
    let workflow = create_workflow(&app, r#"{"name":"w","command":"w"}"#, None).await;
    let history = record_action(&app, &uid_of(&workflow), "2026-12-20T10:05:59.120000Z").await;
    let entry = |actions: Value| {
        let mut entry = versions(&workflow);
        entry["actionsTs"] = actions;
        json!({"folders": [], "forceRefresh": false, "genericStringObjects": [], "notebooks": [], "workflows": [entry]})
    };
    let polled = poll(&app, entry(Value::Null)).await;
    assert_eq!(polled["actionHistories"], json!([history]));
    assert_eq!(polled["workflows"], Value::Null, "{polled}");
    let polled = poll(&app, entry(json!("2001-01-01T00:00:00.000000Z"))).await;
    assert_eq!(polled["actionHistories"], json!([history]));
    let polled = poll(&app, entry(history["latestProcessedAtTimestamp"].clone())).await;
    assert_eq!(polled["actionHistories"], Value::Null, "{polled}");
}

// ---------------------------------------------------------------- uniqueness keys

#[tokio::test]
async fn deleted_object_frees_its_uniqueness_key() {
    let (app, _) = app();
    let first = create_gso(&app, &client_id(1), Some("Global_Key"), None).await;
    delete(&app, &uid_of(&first)).await;
    let second = create_gso(&app, &client_id(2), Some("Global_Key"), None).await;
    assert_ne!(uid_of(&second), uid_of(&first));
}

#[tokio::test]
async fn trashed_object_keeps_it() {
    let (app, store) = app();
    let first = create_gso(&app, &client_id(1), Some("Global_Key"), None).await;
    trash(&app, &uid_of(&first)).await;
    let answer = call(
        &app,
        "CreateGenericStringObject",
        gso_input(
            &client_id(2),
            "JsonEnvVarCollection",
            "{}",
            Some("Global_Key"),
        ),
    )
    .await;
    let output = &answer["data"]["createGenericStringObject"];
    assert_eq!(output["__typename"], json!("UserFacingError"), "{answer}");
    assert_eq!(
        output["error"]["__typename"],
        json!("GenericStringObjectUniqueKeyConflict")
    );
    assert_eq!(store.all().await.unwrap().len(), 1);
}

// ---------------------------------------------------------------- the poll and permissions

#[tokio::test]
async fn null_permissions_ts_alone_does_not_return_an_object() {
    let (app, _) = app();
    let notebook = create_notebook(&app, "N", "n", None).await;
    // Task 3 finding 9: objects created in an earlier session are listed with permissionsTs null.
    for permissions in [Value::Null, json!("2001-01-01T00:00:00.000000Z")] {
        let mut entry = versions(&notebook);
        entry["permissionsTs"] = permissions.clone();
        let polled = poll(&app, poll_input(false, vec![entry])).await;
        assert_eq!(
            polled["notebooks"],
            Value::Null,
            "permissionsTs = {permissions}: {polled}"
        );
    }
    // A null revisionTs or metadataTs still differs.
    for field in ["revisionTs", "metadataTs"] {
        let mut entry = versions(&notebook);
        entry["permissionsTs"] = Value::Null;
        entry[field] = Value::Null;
        let polled = poll(&app, poll_input(false, vec![entry])).await;
        assert_eq!(
            listed(&polled, "notebooks"),
            vec![&notebook],
            "{field} = null"
        );
    }
}

// ---------------------------------------------------------------- sharing

#[tokio::test]
async fn sharing_operations_answer_not_available() {
    let (app, store) = app();
    let folder = create_folder(&app, "F", None).await;
    let notebook = create_notebook(&app, "N", "n", Some(&uid_of(&folder))).await;
    let workflow = create_workflow(&app, r#"{"name":"w","command":"w"}"#, None).await;
    let gso = create_gso(&app, &client_id(1), None, None).await;
    let (nb, wf, gs) = (uid_of(&notebook), uid_of(&workflow), uid_of(&gso));
    let team = json!({"uid": "team_uid", "type": "Team"});
    let before = store.all().await.unwrap();
    let cases = [
        (
            "AddObjectGuests",
            "addObjectGuests",
            json!({"accessLevel": "Editor", "objectUid": nb, "userEmails": ["someone@example.com"]}),
        ),
        (
            "UpdateObjectGuests",
            "updateObjectGuests",
            json!({"accessLevel": "Viewer", "emails": ["someone@example.com"], "objectUid": nb}),
        ),
        (
            "RemoveObjectGuest",
            "removeObjectGuest",
            json!({"email": "someone@example.com", "objectUid": nb, "teamUid": null}),
        ),
        (
            "SetObjectLinkPermissions",
            "setObjectLinkPermissions",
            json!({"accessLevel": "Viewer", "uid": nb}),
        ),
        (
            "RemoveObjectLinkPermissions",
            "removeObjectLinkPermissions",
            json!({"uid": nb}),
        ),
        ("LeaveObject", "leaveObject", json!({"objectUid": nb})),
        (
            "TransferNotebookOwner",
            "transferNotebookOwner",
            json!({"owner": team, "uid": nb}),
        ),
        (
            "TransferWorkflowOwner",
            "transferWorkflowOwner",
            json!({"owner": team, "uid": wf}),
        ),
        (
            "TransferGenericStringObjectOwner",
            "transferGenericStringObjectOwner",
            json!({"owner": team, "uid": gs}),
        ),
    ];
    for (op, field, input) in cases {
        let answer = call(&app, op, input).await;
        let output = &answer["data"][field];
        assert_user_facing_error(output);
        assert_eq!(
            output["error"]["message"],
            json!("Not available on this server."),
            "{op}"
        );
        assert_eq!(
            answer["data"].as_object().unwrap().len(),
            1,
            "{op}: {answer}"
        );
    }
    // Moving to another owner or emptying another owner's trash is the same.
    let mut input = move_input(&nb, None, "Notebook");
    input["newOwner"] = team.clone();
    let answer = call(&app, "MoveObject", input).await;
    assert_eq!(
        answer["data"]["moveObject"]["error"]["message"],
        json!("Not available on this server.")
    );
    trash(&app, &wf).await;
    let after_trash = store.all().await.unwrap();
    let answer = call(&app, "EmptyTrash", json!({"owner": team})).await;
    assert_eq!(
        answer["data"]["emptyTrash"]["error"]["message"],
        json!("Not available on this server.")
    );
    assert_eq!(store.all().await.unwrap(), after_trash);
    // Nothing but the trash changed the store.
    let changed: Vec<String> = after_trash
        .iter()
        .filter(|o| !before.contains(o))
        .map(|o| o.uid.clone())
        .collect();
    assert_eq!(changed, vec![wf]);
}

// ---------------------------------------------------------------- transport

#[tokio::test]
async fn drive_operations_need_the_token() {
    let (app, store) = app_with_token(Some("secret"));
    let (status, _) = call_with(
        &app,
        "GetUpdatedCloudObjects",
        None,
        poll_input(true, vec![]),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call_with(
        &app,
        "CreateNotebook",
        Some("Bearer wrong"),
        notebook_input("T", "x", None),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(store.all().await.unwrap().is_empty());
    let (status, answer) = call_with(
        &app,
        "CreateNotebook",
        Some("Bearer secret"),
        notebook_input("T", "x", None),
    )
    .await;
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
    assert_eq!(
        store.get(&uid_of(&notebook)).await.unwrap().unwrap().data,
        data
    );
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
    call(
        &app,
        "UpdateNotebook",
        json!({"data": format!("{secret} 2"), "revisionTs": null, "title": title,
        "uid": uid}),
    )
    .await;
    call(
        &app,
        "UpdateNotebook",
        json!({"data": format!("{secret} 3"), "revisionTs": "2001-01-01T00:00:00.000000Z",
        "title": title, "uid": uid}),
    )
    .await;
    call(
        &app,
        "UpdateNotebook",
        json!({"data": secret, "revisionTs": null, "title": title, "uid": new_uid()}),
    )
    .await;
    call_with(&app, "CreateNotebook", None, json!({"title": secret})).await;
    poll(&app, poll_input(true, vec![])).await;
    call(&app, "GrabNotebookEditAccess", json!({"uid": uid})).await;
    call(
        &app,
        "MoveObject",
        move_input(&uid, Some(&new_uid()), "Notebook"),
    )
    .await;
    call(&app, "TrashObject", json!({"uid": uid})).await;
    call(&app, "UntrashObject", json!({"uid": uid})).await;
    call(&app, "DeleteObject", json!({"uid": uid})).await;
    call(&app, "EmptyTrash", json!({"owner": owner()})).await;
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("capture works"), "{text}");
    // The handler's own lines are captured too: the bad request above is logged by name.
    assert!(
        text.contains("drive_bad_request op=CreateNotebook"),
        "{text}"
    );
    assert!(!text.contains("SECRET"), "{text}");
}

#[tokio::test]
async fn capture_writes_op_variables_and_answer_but_no_headers() {
    let dir = std::env::temp_dir().join(format!("zischt-capture-{}", new_uid()));
    let capture = Capture::open(&dir).unwrap();
    let token = "capture-test-secret-token";
    let (app, _) = app_with(Some(token), Some(capture));
    let bearer = format!("Bearer {token}");
    let (status, created) = call_with(
        &app,
        "CreateNotebook",
        Some(&bearer),
        notebook_input("captured", "captured text", None),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, _) = call_with(&app, "NoSuchOperation", Some(&bearer), json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(dir.join("graphql.jsonl"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600, "capture file mode {file_mode:o}");
        assert_eq!(dir_mode, 0o700, "capture directory mode {dir_mode:o}");
    }
    let text = std::fs::read_to_string(dir.join("graphql.jsonl")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[0]["op"], json!("CreateNotebook"));
    assert_eq!(lines[0]["status"], json!(200));
    assert_eq!(
        lines[0]["variables"]["input"]["data"],
        json!("captured text")
    );
    assert_eq!(lines[0]["response"], created);
    assert_eq!(lines[1]["op"], json!("NoSuchOperation"));
    assert_eq!(lines[1]["status"], json!(404));
    assert_eq!(lines[1]["response"], Value::Null);
    for line in &lines {
        let keys: BTreeSet<&str> = line
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["op", "variables", "status", "response"])
        );
    }
    assert!(!text.contains(token), "{text}");
    assert!(
        !text.to_ascii_lowercase().contains("authorization"),
        "{text}"
    );
    assert!(
        !text.to_ascii_lowercase().contains("content-type"),
        "{text}"
    );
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
    // Without a real connection there is nothing to upgrade (tests/drive_ws.rs has the real one).
    assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    let line = text
        .lines()
        .find(|line| line.contains("upgrade_attempt"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("method=GET path=/graphql/v2"), "{line}");
    assert!(line.contains("authorization"), "{line}");
    assert!(line.contains("sec-websocket-key"), "{line}");
    assert!(
        line.contains(r#"sec-websocket-protocol="graphql-transport-ws""#),
        "{line}"
    );
    assert!(line.contains(r#"upgrade="websocket""#), "{line}");
    assert!(!text.contains(token), "{text}");
    assert!(!text.contains("c2VjcmV0LWtleS12YWx1ZQ"), "{text}");
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("zischt-drive-{name}-{}", new_uid()))
}

#[tokio::test]
async fn a_failed_save_logs_the_storage_error_but_no_content() {
    let buffer = LogBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let dir = temp_dir("failing");
    let path = dir.join("drive.sqlite");
    let (app, _) = app_on(None, None, DriveStore::open(&path).unwrap());
    // Another process breaks the database under the running store.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE objects")
        .unwrap();
    let (status, _) = call_with(
        &app,
        "CreateNotebook",
        None,
        notebook_input("SECRET-TITLE", "SECRET-NOTEBOOK-TEXT", None),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let text = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let line = text
        .lines()
        .find(|line| line.contains("drive_failed"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("op=CreateNotebook"), "{line}");
    assert!(line.contains("no such table: objects"), "{line}");
    assert!(!text.contains("SECRET"), "{text}");
}

/// Runs the server binary with a config listening on `listen` and storing its
/// database at `database`; returns its exit status and standard error.
fn run_server(
    dir: &std::path::Path,
    listen: &str,
    database: &std::path::Path,
) -> (Option<i32>, String) {
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        format!(
            "listen = \"{listen}\"\ndefault_model = \"local/m\"\n[drive]\ndatabase = \"{}\"\n\
             [[providers]]\nname = \"local\"\nkind = \"scripted\"\n[[providers.models]]\nid = \"m\"\n",
            database.display()
        ),
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zischt-server"))
        .arg("--config")
        .arg(&config)
        .env_remove("ZISCHT_SERVER_CAPTURE_DIR")
        .env("ZISCHT_SERVER_LOG", "info")
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[tokio::test]
async fn a_second_server_that_cannot_bind_leaves_the_database_alone() {
    let dir = temp_dir("second");
    let database = dir.join("drive.sqlite");
    let store = DriveStore::open(&database).unwrap();
    let object = store
        .insert(zischt_server::drive::NewObject::new(
            ObjectKind::Notebook,
            "x",
        ))
        .await
        .unwrap()
        .result;
    store.hold(&object.uid).await.unwrap();
    // The running instance has the port and the notebook held.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = taken.local_addr().unwrap().to_string();
    let (code, stderr) = run_server(&dir, &listen, &database);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("cannot bind"), "{stderr}");
    assert!(
        store
            .get(&object.uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_database_that_cannot_be_opened_exits_with_status_2_naming_it() {
    let dir = temp_dir("unopenable");
    std::fs::create_dir_all(&dir).unwrap();
    // Its directory would have to be a file.
    std::fs::write(dir.join("not-a-dir"), b"").unwrap();
    let database = dir.join("not-a-dir").join("drive.sqlite");
    let (code, stderr) = run_server(&dir, "127.0.0.1:0", &database);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("cannot open the drive database")
            && stderr.contains(&database.display().to_string()),
        "{stderr}"
    );
}
