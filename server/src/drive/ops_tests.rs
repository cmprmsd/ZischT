use rusqlite::params;
use serde_json::{json, Value};

use super::*;

async fn poll(store: &DriveStore, force: bool, notebooks: Value) -> Value {
    let variables = json!({"input": {"folders": [], "forceRefresh": force, "genericStringObjects": [],
                                     "notebooks": notebooks, "workflows": []}});
    let answer = handle(store, "GetUpdatedCloudObjects", &variables)
        .await
        .unwrap()
        .unwrap();
    answer.body["data"]["updatedCloudObjects"].clone()
}

#[tokio::test]
async fn poll_returns_an_action_history_whose_latest_processed_time_differs() {
    let store = DriveStore::open_in_memory().unwrap();
    let object = store
        .insert(NewObject::new(ObjectKind::Workflow, "{}"))
        .await
        .unwrap()
        .result;
    let uid = object.uid.clone();
    store
        .run(move |conn, _| {
            conn.execute(
                "INSERT INTO actions (object_uid, action_type, ts, processed_ts) VALUES (?1, 'EXECUTED', 10, 20)",
                params![uid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let held = |actions: Value| {
        json!([{"actionsTs": actions, "metadataTs": object.metadata_ts.to_wire(),
                "permissionsTs": object.metadata_ts.to_wire(), "revisionTs": object.revision.to_wire(),
                "uid": object.uid}])
    };
    let polled = poll(&store, false, held(Value::Null)).await;
    assert_eq!(polled["workflows"], Value::Null, "{polled}");
    assert_eq!(
        polled["actionHistories"],
        json!([{"actions": [{"__typename": "SingleAction", "actionType": "EXECUTED",
                             "processedAtTimestamp": Timestamp(20).to_wire(), "timestamp": Timestamp(10).to_wire()}],
                "latestProcessedAtTimestamp": Timestamp(20).to_wire(), "latestTimestamp": Timestamp(10).to_wire(),
                "objectType": "Workflow", "uid": object.uid}])
    );
    let polled = poll(&store, false, held(json!(Timestamp(20).to_wire()))).await;
    assert_eq!(polled["actionHistories"], Value::Null, "{polled}");
}

#[test]
fn descendants_are_found_at_any_depth_whatever_the_order() {
    let object = |uid: &str, parent: Option<&str>| StoredObject {
        uid: uid.into(),
        kind: ObjectKind::Folder,
        format: None,
        title: None,
        data: String::new(),
        ai_document_id: None,
        uniqueness_key: None,
        client_id: None,
        parent: parent.map(Into::into),
        revision: Timestamp(1),
        metadata_ts: Timestamp(1),
        trashed_ts: None,
        current_editor: false,
        actions_ts: None,
    };
    let objects = vec![
        object("c", Some("b")),
        object("b", Some("a")),
        object("a", None),
        object("x", None),
        object("y", Some("x")),
    ];
    let found: Vec<String> = descendants_of("a", objects)
        .into_iter()
        .map(|o| o.uid)
        .collect();
    assert_eq!(found, ["c", "b"]);
}

#[tokio::test]
async fn the_answer_carries_the_committed_changes() {
    let store = DriveStore::open_in_memory().unwrap();
    let variables = json!({"input": {"aiDocumentId": null, "conversationId": null, "data": "d", "entrypoint": "Unknown",
                                     "initialFolderId": null, "owner": {"uid": "test_user_uid", "type": "User"},
                                     "title": "t"}});
    let created = handle(&store, "CreateNotebook", &variables)
        .await
        .unwrap()
        .unwrap();
    let notebook = store.all().await.unwrap().remove(0);
    // Stored held by its creator; the change to push says it is not held.
    assert!(notebook.current_editor);
    let unheld = StoredObject {
        current_editor: false,
        ..notebook.clone()
    };
    assert_eq!(created.changes, vec![Change::Content(unheld)]);

    let uid = json!({"input": {"uid": notebook.uid}});
    let trashed = handle(&store, "TrashObject", &uid).await.unwrap().unwrap();
    let stored = store.get(&notebook.uid).await.unwrap().unwrap();
    assert_eq!(trashed.changes, vec![Change::Metadata(stored)]);

    let deleted = handle(&store, "DeleteObject", &uid).await.unwrap().unwrap();
    assert_eq!(deleted.changes, vec![Change::Deleted(notebook.uid.clone())]);

    // Reads and refusals change nothing.
    let polled = handle(
        &store,
        "GetUpdatedCloudObjects",
        &json!({"input": {"forceRefresh": true}}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(polled.changes.is_empty());
    let refused = handle(
        &store,
        "LeaveObject",
        &json!({"input": {"objectUid": notebook.uid}}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(refused.changes.is_empty());
}
