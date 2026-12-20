use super::*;

fn note(data: &str) -> NewObject {
    let mut new = NewObject::new(ObjectKind::Notebook, data);
    new.title = Some("Title".into());
    new
}

fn temp_db(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("warp-drive-{name}-{}", new_uid()));
    dir.join("drive.sqlite")
}

#[tokio::test]
async fn clock_resumes_above_stored_timestamps() {
    let path = temp_db("clock");
    let store = DriveStore::open(&path).unwrap();
    let object = store.insert(note("a")).await.unwrap();
    let future = Timestamp(object.revision.0 + 3_600_000_000);
    let uid = object.uid.clone();
    store
        .run(move |conn, _| {
            conn.execute("UPDATE objects SET revision = ?2, metadata_ts = ?2 WHERE uid = ?1", params![uid, future.0])?;
            Ok(())
        })
        .await
        .unwrap();
    drop(store);
    let store = DriveStore::open(&path).unwrap();
    let next = store.insert(note("b")).await.unwrap();
    assert!(next.revision > future);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn inserted_object_is_read_back_after_reopen() {
    let path = temp_db("reopen");
    let store = DriveStore::open(&path).unwrap();
    let mut new = note("hello");
    new.format = Some("md".into());
    new.client_id = Some("Client-1".into());
    let inserted = store.insert(new).await.unwrap();
    assert!(is_valid_uid(&inserted.uid));
    assert_eq!(inserted.revision, inserted.metadata_ts);
    drop(store);
    let store = DriveStore::open(&path).unwrap();
    assert_eq!(store.get(&inserted.uid).await.unwrap(), Some(inserted.clone()));
    assert_eq!(store.all().await.unwrap(), vec![inserted]);
    assert_eq!(store.get("nope").await.unwrap(), None);
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn update_with_matching_revision_bumps_revision_only() {
    let store = DriveStore::open_in_memory().unwrap();
    let before = store.insert(note("old")).await.unwrap();
    let outcome = store
        .update_content(&before.uid, ObjectKind::Notebook, Some(before.revision), Some("New".into()), "new".into())
        .await
        .unwrap();
    let UpdateOutcome::Updated(after) = outcome else { panic!("{outcome:?}") };
    assert!(after.revision > before.revision);
    assert_eq!(after.metadata_ts, before.metadata_ts);
    assert_eq!((after.title.as_deref(), after.data.as_str()), (Some("New"), "new"));
    assert_eq!(store.get(&before.uid).await.unwrap(), Some(after));
}

#[tokio::test]
async fn stale_revision_is_rejected_with_the_stored_object() {
    let store = DriveStore::open_in_memory().unwrap();
    let before = store.insert(note("old")).await.unwrap();
    let stale = Timestamp(before.revision.0 - 1);
    let outcome = store
        .update_content(&before.uid, ObjectKind::Notebook, Some(stale), None, "new".into())
        .await
        .unwrap();
    assert_eq!(outcome, UpdateOutcome::Rejected(before.clone()));
    assert_eq!(store.get(&before.uid).await.unwrap(), Some(before));
}

#[tokio::test]
async fn null_expected_revision_always_updates() {
    let store = DriveStore::open_in_memory().unwrap();
    let before = store.insert(note("old")).await.unwrap();
    let outcome = store
        .update_content(&before.uid, ObjectKind::Notebook, None, None, "new".into())
        .await
        .unwrap();
    assert!(matches!(outcome, UpdateOutcome::Updated(o) if o.data == "new" && o.revision > before.revision));
}

#[tokio::test]
async fn update_of_unknown_uid_is_not_found() {
    let store = DriveStore::open_in_memory().unwrap();
    let outcome = store
        .update_content(&new_uid(), ObjectKind::Notebook, None, None, "x".into())
        .await
        .unwrap();
    assert_eq!(outcome, UpdateOutcome::NotFound);
    let object = store.insert(note("a")).await.unwrap();
    let wrong_kind = store.update_content(&object.uid, ObjectKind::Workflow, None, None, "x".into()).await.unwrap();
    assert_eq!(wrong_kind, UpdateOutcome::NotFound);
}

#[tokio::test]
async fn insert_under_a_missing_or_non_folder_parent_is_invalid_parent() {
    let store = DriveStore::open_in_memory().unwrap();
    let mut orphan = note("a");
    orphan.parent = Some(new_uid());
    assert!(matches!(store.insert(orphan).await, Err(DriveError::InvalidParent)));
    let not_folder = store.insert(note("b")).await.unwrap();
    let mut child = note("c");
    child.parent = Some(not_folder.uid);
    assert!(matches!(store.insert(child).await, Err(DriveError::InvalidParent)));
    let folder = store.insert(NewObject::new(ObjectKind::Folder, "")).await.unwrap();
    let mut child = note("d");
    child.parent = Some(folder.uid.clone());
    assert_eq!(store.insert(child).await.unwrap().parent, Some(folder.uid));
}

#[tokio::test]
async fn duplicate_uniqueness_key_conflicts() {
    let store = DriveStore::open_in_memory().unwrap();
    let mut a = NewObject::new(ObjectKind::GenericStringObject, "{}");
    a.uniqueness_key = Some("k".into());
    store.insert(a.clone()).await.unwrap();
    assert!(matches!(store.insert(a).await, Err(DriveError::UniqueKeyConflict)));
}

#[tokio::test]
async fn a_newer_schema_version_is_refused_naming_both_numbers() {
    let path = temp_db("version");
    drop(DriveStore::open(&path).unwrap());
    rusqlite::Connection::open(&path).unwrap().pragma_update(None, "user_version", 7).unwrap();
    let err = DriveStore::open(&path).err().unwrap().to_string();
    assert!(err.contains('7') && err.contains('1'), "{err}");
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

fn preference(client: &str, key: &str) -> NewObject {
    let mut new = NewObject::new(ObjectKind::GenericStringObject, "{}");
    new.format = Some("JsonPreference".into());
    new.client_id = Some(client.into());
    new.uniqueness_key = Some(key.into());
    new
}

#[tokio::test]
async fn insert_all_creates_every_object_in_request_order() {
    let store = DriveStore::open_in_memory().unwrap();
    let created = store.insert_all(vec![preference("Client-1", "a"), preference("Client-2", "b")]).await.unwrap();
    let clients: Vec<_> = created.iter().map(|o| o.client_id.clone().unwrap()).collect();
    assert_eq!(clients, ["Client-1", "Client-2"]);
    assert!(created[0].revision < created[1].revision);
    assert_eq!(store.all().await.unwrap(), created);
}

#[tokio::test]
async fn insert_all_creates_nothing_when_one_object_conflicts() {
    let store = DriveStore::open_in_memory().unwrap();
    let first = store.insert_all(vec![preference("Client-1", "a")]).await.unwrap();
    let result = store
        .insert_all(vec![preference("Client-2", "b"), preference("Client-3", "a"), preference("Client-4", "c")])
        .await;
    assert!(matches!(result, Err(DriveError::UniqueKeyConflict)), "{result:?}");
    assert_eq!(store.all().await.unwrap(), first);
    let mut orphan = preference("Client-5", "d");
    orphan.parent = Some(new_uid());
    let result = store.insert_all(vec![preference("Client-6", "e"), orphan]).await;
    assert!(matches!(result, Err(DriveError::InvalidParent)), "{result:?}");
    assert_eq!(store.all().await.unwrap(), first);
}

#[tokio::test]
async fn insert_all_returns_the_stored_object_for_a_known_client_id() {
    let store = DriveStore::open_in_memory().unwrap();
    let first = store.insert_all(vec![preference("Client-1", "a")]).await.unwrap();
    let again = store.insert_all(vec![preference("Client-1", "a"), preference("Client-2", "b")]).await.unwrap();
    assert_eq!(again[0], first[0]);
    assert_eq!(again[1].client_id.as_deref(), Some("Client-2"));
    assert_eq!(store.all().await.unwrap().len(), 2);
}

#[tokio::test]
async fn tombstones_are_found_by_uid_and_advance_the_clock() {
    let store = DriveStore::open_in_memory().unwrap();
    let object = store.insert(note("a")).await.unwrap();
    let gone = new_uid();
    let deleted = store.insert_tombstone(&gone, ObjectKind::Workflow).await.unwrap();
    assert!(deleted > object.revision);
    let found = store.tombstoned(vec![gone.clone(), object.uid.clone(), new_uid()]).await.unwrap();
    assert_eq!(found, std::collections::HashSet::from([gone]));
}

#[tokio::test]
async fn action_histories_group_processed_actions_per_object() {
    let store = DriveStore::open_in_memory().unwrap();
    let object = store.insert(note("a")).await.unwrap();
    let other = store.insert(note("b")).await.unwrap();
    let uid = object.uid.clone();
    store
        .run(move |conn, _| {
            conn.execute(
                "INSERT INTO actions (object_uid, action_type, ts, processed_ts) VALUES \
                 (?1, 'EXECUTED', 10, 20), (?1, 'EXECUTED', 30, 40), (?1, 'EXECUTED', 50, NULL)",
                params![uid],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let histories = store.action_histories(vec![object.uid.clone(), other.uid.clone()]).await.unwrap();
    assert_eq!(
        histories,
        vec![ActionHistory {
            uid: object.uid.clone(),
            kind: ObjectKind::Notebook,
            actions: vec![
                ActionRecord { action_type: "EXECUTED".into(), ts: Timestamp(10), processed_ts: Timestamp(20) },
                ActionRecord { action_type: "EXECUTED".into(), ts: Timestamp(30), processed_ts: Timestamp(40) },
            ],
        }]
    );
}
