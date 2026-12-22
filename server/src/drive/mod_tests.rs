use super::*;

fn note(data: &str) -> NewObject {
    let mut new = NewObject::new(ObjectKind::Notebook, data);
    new.title = Some("Title".into());
    new
}

fn temp_db(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("zischt-drive-{name}-{}", new_uid()));
    dir.join("drive.sqlite")
}

#[tokio::test]
async fn clock_resumes_above_stored_timestamps() {
    let path = temp_db("clock");
    let store = DriveStore::open(&path).unwrap();
    let object = store.insert(note("a")).await.unwrap().result;
    let future = Timestamp(object.revision.0 + 3_600_000_000);
    let uid = object.uid.clone();
    store
        .run(move |conn, _| {
            conn.execute(
                "UPDATE objects SET revision = ?2, metadata_ts = ?2 WHERE uid = ?1",
                params![uid, future.0],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    drop(store);
    let store = DriveStore::open(&path).unwrap();
    let next = store.insert(note("b")).await.unwrap().result;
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
    let inserted = store.insert(new).await.unwrap().result;
    assert!(is_valid_uid(&inserted.uid));
    assert_eq!(inserted.revision, inserted.metadata_ts);
    drop(store);
    let store = DriveStore::open(&path).unwrap();
    assert_eq!(
        store.get(&inserted.uid).await.unwrap(),
        Some(inserted.clone())
    );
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
    let before = store.insert(note("old")).await.unwrap().result;
    let outcome = store
        .update_content(
            &before.uid,
            ObjectKind::Notebook,
            Some(before.revision),
            Some("New".into()),
            "new".into(),
        )
        .await
        .unwrap()
        .result;
    let UpdateOutcome::Updated(after) = outcome else {
        panic!("{outcome:?}")
    };
    assert!(after.revision > before.revision);
    assert_eq!(after.metadata_ts, before.metadata_ts);
    assert_eq!(
        (after.title.as_deref(), after.data.as_str()),
        (Some("New"), "new")
    );
    assert_eq!(store.get(&before.uid).await.unwrap(), Some(after));
}

#[tokio::test]
async fn stale_revision_is_rejected_with_the_stored_object() {
    let store = DriveStore::open_in_memory().unwrap();
    let before = store.insert(note("old")).await.unwrap().result;
    let stale = Timestamp(before.revision.0 - 1);
    let outcome = store
        .update_content(
            &before.uid,
            ObjectKind::Notebook,
            Some(stale),
            None,
            "new".into(),
        )
        .await
        .unwrap()
        .result;
    assert_eq!(outcome, UpdateOutcome::Rejected(before.clone()));
    assert_eq!(store.get(&before.uid).await.unwrap(), Some(before));
}

#[tokio::test]
async fn null_expected_revision_always_updates() {
    let store = DriveStore::open_in_memory().unwrap();
    let before = store.insert(note("old")).await.unwrap().result;
    let outcome = store
        .update_content(&before.uid, ObjectKind::Notebook, None, None, "new".into())
        .await
        .unwrap()
        .result;
    assert!(
        matches!(outcome, UpdateOutcome::Updated(o) if o.data == "new" && o.revision > before.revision)
    );
}

#[tokio::test]
async fn update_of_unknown_uid_is_not_found() {
    let store = DriveStore::open_in_memory().unwrap();
    let outcome = store
        .update_content(&new_uid(), ObjectKind::Notebook, None, None, "x".into())
        .await
        .unwrap()
        .result;
    assert_eq!(outcome, UpdateOutcome::NotFound);
    let object = store.insert(note("a")).await.unwrap().result;
    let wrong_kind = store
        .update_content(&object.uid, ObjectKind::Workflow, None, None, "x".into())
        .await
        .unwrap()
        .result;
    assert_eq!(wrong_kind, UpdateOutcome::NotFound);
}

#[tokio::test]
async fn insert_under_a_missing_or_non_folder_parent_is_invalid_parent() {
    let store = DriveStore::open_in_memory().unwrap();
    let mut orphan = note("a");
    orphan.parent = Some(new_uid());
    assert!(matches!(
        store.insert(orphan).await,
        Err(DriveError::InvalidParent)
    ));
    let not_folder = store.insert(note("b")).await.unwrap().result;
    let mut child = note("c");
    child.parent = Some(not_folder.uid);
    assert!(matches!(
        store.insert(child).await,
        Err(DriveError::InvalidParent)
    ));
    let folder = store
        .insert(NewObject::new(ObjectKind::Folder, ""))
        .await
        .unwrap()
        .result;
    let mut child = note("d");
    child.parent = Some(folder.uid.clone());
    assert_eq!(
        store.insert(child).await.unwrap().result.parent,
        Some(folder.uid)
    );
}

#[tokio::test]
async fn duplicate_uniqueness_key_conflicts() {
    let store = DriveStore::open_in_memory().unwrap();
    let mut a = NewObject::new(ObjectKind::GenericStringObject, "{}");
    a.uniqueness_key = Some("k".into());
    store.insert(a.clone()).await.unwrap();
    assert!(matches!(
        store.insert(a).await,
        Err(DriveError::UniqueKeyConflict)
    ));
}

#[tokio::test]
async fn a_newer_schema_version_is_refused_naming_both_numbers() {
    let path = temp_db("version");
    drop(DriveStore::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 7)
        .unwrap();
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
    let created = store
        .insert_all(vec![
            preference("Client-1", "a"),
            preference("Client-2", "b"),
        ])
        .await
        .unwrap()
        .result;
    let clients: Vec<_> = created
        .iter()
        .map(|o| o.client_id.clone().unwrap())
        .collect();
    assert_eq!(clients, ["Client-1", "Client-2"]);
    assert!(created[0].revision < created[1].revision);
    assert_eq!(store.all().await.unwrap(), created);
}

#[tokio::test]
async fn insert_all_creates_nothing_when_one_object_conflicts() {
    let store = DriveStore::open_in_memory().unwrap();
    let first = store
        .insert_all(vec![preference("Client-1", "a")])
        .await
        .unwrap()
        .result;
    let result = store
        .insert_all(vec![
            preference("Client-2", "b"),
            preference("Client-3", "a"),
            preference("Client-4", "c"),
        ])
        .await;
    assert!(
        matches!(result, Err(DriveError::UniqueKeyConflict)),
        "{result:?}"
    );
    assert_eq!(store.all().await.unwrap(), first);
    let mut orphan = preference("Client-5", "d");
    orphan.parent = Some(new_uid());
    let result = store
        .insert_all(vec![preference("Client-6", "e"), orphan])
        .await;
    assert!(
        matches!(result, Err(DriveError::InvalidParent)),
        "{result:?}"
    );
    assert_eq!(store.all().await.unwrap(), first);
}

#[tokio::test]
async fn insert_all_returns_the_stored_object_for_a_known_client_id() {
    let store = DriveStore::open_in_memory().unwrap();
    let first = store
        .insert_all(vec![preference("Client-1", "a")])
        .await
        .unwrap()
        .result;
    let again = store
        .insert_all(vec![
            preference("Client-1", "a"),
            preference("Client-2", "b"),
        ])
        .await
        .unwrap();
    // Only the object actually created is a change.
    assert_eq!(
        again.changes,
        vec![Change::Content(again.result[1].clone())]
    );
    let again = again.result;
    assert_eq!(again[0], first[0]);
    assert_eq!(again[1].client_id.as_deref(), Some("Client-2"));
    assert_eq!(store.all().await.unwrap().len(), 2);
}

#[tokio::test]
async fn tombstones_are_found_by_uid_and_advance_the_clock() {
    let store = DriveStore::open_in_memory().unwrap();
    let object = store.insert(note("a")).await.unwrap().result;
    let gone = new_uid();
    let deleted = store
        .insert_tombstone(&gone, ObjectKind::Workflow)
        .await
        .unwrap();
    assert!(deleted > object.revision);
    let found = store
        .tombstoned(vec![gone.clone(), object.uid.clone(), new_uid()])
        .await
        .unwrap();
    assert_eq!(found, std::collections::HashSet::from([gone]));
}

#[tokio::test]
async fn action_histories_group_processed_actions_per_object() {
    let store = DriveStore::open_in_memory().unwrap();
    let object = store.insert(note("a")).await.unwrap().result;
    let other = store.insert(note("b")).await.unwrap().result;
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
    let histories = store
        .action_histories(vec![object.uid.clone(), other.uid.clone()])
        .await
        .unwrap();
    assert_eq!(
        histories,
        vec![ActionHistory {
            uid: object.uid.clone(),
            kind: ObjectKind::Notebook,
            actions: vec![
                ActionRecord {
                    action_type: "EXECUTED".into(),
                    ts: Timestamp(10),
                    processed_ts: Timestamp(20)
                },
                ActionRecord {
                    action_type: "EXECUTED".into(),
                    ts: Timestamp(30),
                    processed_ts: Timestamp(40)
                },
            ],
        }]
    );
}

fn folder() -> NewObject {
    let mut new = NewObject::new(ObjectKind::Folder, "");
    new.title = Some("Folder".into());
    new
}

fn inside(mut new: NewObject, parent: &StoredObject) -> NewObject {
    new.parent = Some(parent.uid.clone());
    new
}

#[tokio::test]
async fn untrash_under_a_deleted_or_trashed_parent_moves_the_object_to_the_root() {
    let store = DriveStore::open_in_memory().unwrap();
    // Trashed parent.
    let parent = store.insert(folder()).await.unwrap().result;
    let child = store
        .insert(inside(note("a"), &parent))
        .await
        .unwrap()
        .result;
    store.trash(&child.uid).await.unwrap();
    store.trash(&parent.uid).await.unwrap();
    let restored = store.untrash(&child.uid).await.unwrap().result;
    assert_eq!((restored.parent, restored.trashed_ts), (None, None));

    // Trashed grandparent: the parent is not trashed itself but would still show as trashed.
    let top = store.insert(folder()).await.unwrap().result;
    let middle = store.insert(inside(folder(), &top)).await.unwrap().result;
    let child = store
        .insert(inside(note("b"), &middle))
        .await
        .unwrap()
        .result;
    store.trash(&child.uid).await.unwrap();
    store.trash(&top.uid).await.unwrap();
    assert_eq!(store.untrash(&child.uid).await.unwrap().result.parent, None);

    // Deleted parent: the API deletes children with their folder, so make the row by hand.
    let child = store.insert(note("c")).await.unwrap().result;
    store.trash(&child.uid).await.unwrap();
    let (uid, gone) = (child.uid.clone(), new_uid());
    store
        .run(move |conn, _| {
            conn.execute(
                "UPDATE objects SET parent = ?2 WHERE uid = ?1",
                params![uid, gone],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(store.untrash(&child.uid).await.unwrap().result.parent, None);

    // A parent that is fine is kept.
    let kept = store.insert(folder()).await.unwrap().result;
    let child = store.insert(inside(note("d"), &kept)).await.unwrap().result;
    store.trash(&child.uid).await.unwrap();
    assert_eq!(
        store.untrash(&child.uid).await.unwrap().result.parent,
        Some(kept.uid)
    );
}

#[tokio::test]
async fn mutating_methods_return_their_changes() {
    let store = DriveStore::open_in_memory().unwrap();
    let created = store.insert(note("a")).await.unwrap();
    assert_eq!(
        created.changes,
        vec![Change::Content(created.result.clone())]
    );
    let object = created.result;

    let bulk = store.insert_all(vec![note("b"), note("c")]).await.unwrap();
    assert_eq!(
        bulk.changes,
        bulk.result
            .iter()
            .cloned()
            .map(Change::Content)
            .collect::<Vec<_>>()
    );

    let updated = store
        .update_content(&object.uid, ObjectKind::Notebook, None, None, "new".into())
        .await
        .unwrap();
    let UpdateOutcome::Updated(after) = &updated.result else {
        panic!("{:?}", updated.result)
    };
    assert_eq!(updated.changes, vec![Change::Content(after.clone())]);
    let rejected = store
        .update_content(
            &object.uid,
            ObjectKind::Notebook,
            Some(Timestamp(1)),
            None,
            "x".into(),
        )
        .await
        .unwrap();
    assert!(rejected.changes.is_empty());

    let trashed = store.trash(&object.uid).await.unwrap();
    assert_eq!(
        trashed.changes,
        vec![Change::Metadata(trashed.result.clone())]
    );
    assert!(store.trash(&object.uid).await.unwrap().changes.is_empty());
    let untrashed = store.untrash(&object.uid).await.unwrap();
    assert_eq!(
        untrashed.changes,
        vec![Change::Metadata(untrashed.result.clone())]
    );
    assert!(store.untrash(&object.uid).await.unwrap().changes.is_empty());

    let parent = store.insert(folder()).await.unwrap().result;
    let moved = store
        .move_to(&object.uid, Some(parent.uid.clone()))
        .await
        .unwrap();
    assert_eq!(moved.changes, vec![Change::Metadata(moved.result.clone())]);
    assert!(store
        .move_to(&object.uid, Some(parent.uid.clone()))
        .await
        .unwrap()
        .changes
        .is_empty());

    let grabbed = store.hold(&object.uid).await.unwrap();
    assert_eq!(
        grabbed.changes,
        vec![Change::Metadata(grabbed.result.clone())]
    );
    assert!(store.hold(&object.uid).await.unwrap().changes.is_empty());
    // Two holds: the first release changes nothing, the second clears the flag.
    let first = store.release(&object.uid).await.unwrap();
    assert!(first.result.1 && first.changes.is_empty());
    let second = store.release(&object.uid).await.unwrap();
    assert!(!second.result.1 && !second.result.0.current_editor);
    assert_eq!(
        second.changes,
        vec![Change::Metadata(second.result.0.clone())]
    );
    let extra = store.release(&object.uid).await.unwrap();
    assert!(!extra.result.1 && extra.changes.is_empty());

    let recorded = store
        .record_action(&object.uid, "EXECUTED".into(), Timestamp(5))
        .await
        .unwrap();
    assert_eq!(
        recorded.changes,
        vec![Change::Action {
            uid: object.uid.clone(),
            history: recorded.result.clone()
        }]
    );

    let deleted = store.delete(&parent.uid).await.unwrap();
    let mut uids: Vec<String> = deleted.result.iter().map(|(uid, _)| uid.clone()).collect();
    uids.sort();
    let mut expected = vec![parent.uid.clone(), object.uid.clone()];
    expected.sort();
    assert_eq!(uids, expected);
    let mut changed: Vec<Change> = deleted.changes;
    changed.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(
        changed,
        expected
            .iter()
            .cloned()
            .map(Change::Deleted)
            .collect::<Vec<_>>()
    );
    let again = store.delete(&parent.uid).await.unwrap();
    assert!(again.result.is_empty() && again.changes.is_empty());
}

#[tokio::test]
async fn delete_removes_the_actions_and_tombstones_every_uid_in_one_timestamp_order() {
    let store = DriveStore::open_in_memory().unwrap();
    let top = store.insert(folder()).await.unwrap().result;
    let child = store
        .insert(inside(NewObject::new(ObjectKind::Workflow, "{}"), &top))
        .await
        .unwrap()
        .result;
    store
        .record_action(&child.uid, "EXECUTED".into(), Timestamp(5))
        .await
        .unwrap();
    let deleted = store.delete(&top.uid).await.unwrap().result;
    assert!(deleted.contains(&(top.uid.clone(), ObjectKind::Folder)));
    assert!(deleted.contains(&(child.uid.clone(), ObjectKind::Workflow)));
    let remaining: i64 = store
        .run(|conn, _| Ok(conn.query_row("SELECT count(*) FROM actions", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(remaining, 0);
    let found = store
        .tombstoned(vec![top.uid.clone(), child.uid.clone()])
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    let next = store.insert(note("later")).await.unwrap().result;
    let max_deleted: i64 = store
        .run(|conn, _| {
            Ok(conn.query_row("SELECT max(deleted_ts) FROM tombstones", [], |r| r.get(0))?)
        })
        .await
        .unwrap();
    assert!(next.revision.0 > max_deleted);
}

#[test]
fn change_debug_does_not_show_content() {
    let object = StoredObject {
        uid: "u".repeat(22),
        kind: ObjectKind::Notebook,
        format: Some("SECRET-FORMAT".into()),
        title: Some("SECRET-TITLE".into()),
        data: "SECRET-DATA".into(),
        ai_document_id: None,
        uniqueness_key: Some("SECRET-KEY".into()),
        client_id: None,
        parent: None,
        revision: Timestamp(1),
        metadata_ts: Timestamp(1),
        trashed_ts: None,
        current_editor: false,
        actions_ts: None,
    };
    for change in [Change::Content(object.clone()), Change::Metadata(object)] {
        let text = format!("{change:?}");
        assert!(text.contains(&"u".repeat(22)), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }
}

#[tokio::test]
async fn edit_holds_are_cleared_when_the_store_opens() {
    let path = temp_db("holds");
    let store = DriveStore::open(&path).unwrap();
    let object = store.insert(note("held")).await.unwrap().result;
    store.hold(&object.uid).await.unwrap();
    let held = store.get(&object.uid).await.unwrap().unwrap();
    assert!(held.current_editor);
    drop(store);

    let store = DriveStore::open(&path).unwrap();
    let reopened = store.get(&object.uid).await.unwrap().unwrap();
    assert!(!reopened.current_editor);
    // No timestamp is bumped for it.
    assert_eq!(reopened.metadata_ts, held.metadata_ts);
    // The count starts at 0: one hold and one release clear it again.
    store.hold(&object.uid).await.unwrap();
    assert!(!store.release(&object.uid).await.unwrap().result.1);
    assert!(
        !store
            .get(&object.uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
}

#[tokio::test]
async fn clear_holds_forgets_every_count_and_flag() {
    let store = DriveStore::open_in_memory().unwrap();
    let object = store.insert(note("held")).await.unwrap().result;
    store.hold(&object.uid).await.unwrap();
    store.hold(&object.uid).await.unwrap();
    // Not while someone is connected.
    assert_eq!(store.clear_holds_if(|| false).await.unwrap(), None);
    assert!(
        store
            .get(&object.uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
    assert_eq!(store.clear_holds_if(|| true).await.unwrap(), Some(1));
    assert!(
        !store
            .get(&object.uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
    // A single hold is now the only one.
    store.hold(&object.uid).await.unwrap();
    let released = store.release(&object.uid).await.unwrap();
    assert!(!released.result.1);
    assert_eq!(released.changes.len(), 1);
}

#[tokio::test]
async fn a_notebook_created_held_by_its_creator_counts_one_hold() {
    let store = DriveStore::open_in_memory().unwrap();
    let mut new = note("created");
    new.held_by_creator = true;
    let created = store.insert_all(vec![new]).await.unwrap();
    let object = created.result[0].clone();
    assert!(object.current_editor);
    assert_eq!(created.changes, vec![Change::Content(object.clone())]);
    // A create repeated with the same client id returns the first object and
    // counts nothing more (notebooks carry no client id on the wire today; the
    // store would handle one this way).
    let mut repeated = note("created");
    repeated.held_by_creator = true;
    repeated.client_id = Some("Client-1".into());
    let first = store
        .insert_all(vec![repeated.clone()])
        .await
        .unwrap()
        .result[0]
        .clone();
    let again = store.insert_all(vec![repeated]).await.unwrap();
    assert_eq!(again.result[0], first);
    assert!(again.changes.is_empty());
    assert!(!store.release(&first.uid).await.unwrap().result.1);
    assert!(!store.get(&first.uid).await.unwrap().unwrap().current_editor);
    // The creator's give-up balances it.
    let released = store.release(&object.uid).await.unwrap();
    assert!(!released.result.1);
    assert_eq!(released.changes.len(), 1);
    assert!(
        !store
            .get(&object.uid)
            .await
            .unwrap()
            .unwrap()
            .current_editor
    );
}

#[tokio::test]
async fn a_far_future_action_timestamp_does_not_move_the_clock() {
    let path = temp_db("future-action");
    let store = DriveStore::open(&path).unwrap();
    let object = store.insert(note("a")).await.unwrap().result;
    // The terminal's own clock value, stored as given.
    let far = Timestamp::parse_wire("2099-01-01T00:00:00Z").unwrap();
    store
        .record_action(&object.uid, "EXECUTED".into(), far)
        .await
        .unwrap();
    drop(store);
    let store = DriveStore::open(&path).unwrap();
    let next = store.insert(note("b")).await.unwrap().result;
    assert!(next.revision < far, "{}", next.revision.to_wire());
    assert!(next.revision > object.revision);
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn retried_update_with_identical_content_is_not_a_conflict() {
    let store = DriveStore::open_in_memory().unwrap();
    let before = store.insert(note("old")).await.unwrap().result;
    let first = store
        .update_content(
            &before.uid,
            ObjectKind::Notebook,
            Some(before.revision),
            Some("New".into()),
            "new".into(),
        )
        .await
        .unwrap();
    let UpdateOutcome::Updated(after) = first.result else {
        panic!("{:?}", first.result)
    };
    // The answer was lost; the terminal sends the same save again with the old revision.
    let retried = store
        .update_content(
            &before.uid,
            ObjectKind::Notebook,
            Some(before.revision),
            Some("New".into()),
            "new".into(),
        )
        .await
        .unwrap();
    assert_eq!(retried.result, UpdateOutcome::Updated(after.clone()));
    assert!(retried.changes.is_empty());
    assert_eq!(store.get(&before.uid).await.unwrap(), Some(after.clone()));
    // Different text, or a different title, with the old revision is still a conflict.
    let other = store
        .update_content(
            &before.uid,
            ObjectKind::Notebook,
            Some(before.revision),
            Some("New".into()),
            "other".into(),
        )
        .await
        .unwrap();
    assert_eq!(other.result, UpdateOutcome::Rejected(after.clone()));
    let retitled = store
        .update_content(
            &before.uid,
            ObjectKind::Notebook,
            Some(before.revision),
            Some("Other".into()),
            "new".into(),
        )
        .await
        .unwrap();
    assert_eq!(retitled.result, UpdateOutcome::Rejected(after));
}

#[tokio::test]
async fn an_outside_lock_is_waited_for() {
    let path = temp_db("busy");
    let store = DriveStore::open(&path).unwrap();
    let timeout: i64 = store
        .run(|conn, _| Ok(conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(timeout, 5000);
    // An outside writer (sqlite3's `.backup` reads, but a shell may write) holds
    // the lock briefly; the store's write waits for it instead of failing.
    let outside = rusqlite::Connection::open(&path).unwrap();
    outside.execute_batch("BEGIN IMMEDIATE").unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        outside.execute_batch("COMMIT").unwrap();
    });
    store.insert(note("waits")).await.unwrap();
    release.join().unwrap();
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn an_existing_database_file_is_made_private() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_db("mode");
    let dir = path.parent().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&path, b"").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    drop(DriveStore::open(&path).unwrap());
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    // An existing directory is left as it is.
    assert_eq!(mode(dir), 0o755);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn an_objects_action_history_keeps_its_newest_100_actions() {
    let store = DriveStore::open_in_memory().unwrap();
    let busy = store
        .insert(NewObject::new(ObjectKind::Workflow, "{}"))
        .await
        .unwrap()
        .result;
    let quiet = store
        .insert(NewObject::new(ObjectKind::Workflow, "{}"))
        .await
        .unwrap()
        .result;
    store
        .record_action(&quiet.uid, "EXECUTED".into(), Timestamp(1))
        .await
        .unwrap();
    store
        .record_action(&quiet.uid, "EXECUTED".into(), Timestamp(2))
        .await
        .unwrap();
    let mut last = None;
    for n in 0..105 {
        last = Some(
            store
                .record_action(&busy.uid, "EXECUTED".into(), Timestamp(1_000 + n))
                .await
                .unwrap()
                .result,
        );
    }
    let newest: Vec<i64> = (5..105).map(|n| 1_000 + n).collect();
    let ts = |history: &ActionHistory| history.actions.iter().map(|a| a.ts.0).collect::<Vec<_>>();
    // The answer to the 105th record, a later read, and the rows kept agree.
    assert_eq!(ts(&last.unwrap()), newest);
    let histories = store
        .action_histories(vec![busy.uid.clone(), quiet.uid.clone()])
        .await
        .unwrap();
    assert_eq!(ts(&histories[0]), newest);
    assert_eq!(ts(&histories[1]), vec![1, 2]);
    let uid = busy.uid.clone();
    let rows: i64 = store
        .run(move |conn, _| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM actions WHERE object_uid = ?1",
                [uid],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(rows, 100);
}

#[tokio::test]
async fn existing_wal_and_shm_files_are_made_private() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_db("walmode");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let side = |suffix: &str| {
        let mut name = path.clone().into_os_string();
        name.push(suffix);
        std::path::PathBuf::from(name)
    };
    // Another connection (an outside `sqlite3`, or files left by an older server)
    // keeps the side files in place while the store opens.
    let other = Connection::open(&path).unwrap();
    other.pragma_update(None, "journal_mode", "WAL").unwrap();
    other
        .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
        .unwrap();
    for file in [path.clone(), side("-wal"), side("-shm")] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let store = DriveStore::open(&path).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for file in [side("-wal"), side("-shm")] {
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
    drop(store);
    drop(other);
    // Absent side files are no error.
    let fresh = temp_db("walabsent");
    drop(DriveStore::open(&fresh).unwrap());
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    std::fs::remove_dir_all(fresh.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn live_objects_of_format_are_generic_string_objects_only() {
    let store = DriveStore::open_in_memory().unwrap();
    let mut rule = NewObject::new(ObjectKind::GenericStringObject, "{}");
    rule.format = Some("JsonAIFact".into());
    let rule = store.insert(rule).await.unwrap().result;
    // A notebook whose format field happens to hold the same string.
    let mut odd = note("not a rule");
    odd.format = Some("JsonAIFact".into());
    store.insert(odd).await.unwrap();
    let live = store.live_objects_of_format("JsonAIFact").await.unwrap();
    assert_eq!(live, vec![rule]);
}
