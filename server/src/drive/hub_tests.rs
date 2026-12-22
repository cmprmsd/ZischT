use super::*;
use crate::drive::{DriveStore, NewObject, ObjectKind};

fn uid_of(change: &Change) -> &str {
    match change {
        Change::Content(object) | Change::Metadata(object) => &object.uid,
        Change::Deleted(uid) | Change::Action { uid, .. } => uid,
    }
}

#[tokio::test]
async fn a_change_published_after_its_objects_delete_is_dropped() {
    let store = DriveStore::open_in_memory().unwrap();
    let gone = store
        .insert(NewObject::new(ObjectKind::Notebook, "a"))
        .await
        .unwrap()
        .result;
    let kept = store
        .insert(NewObject::new(ObjectKind::Notebook, "b"))
        .await
        .unwrap()
        .result;
    let history = store
        .record_action(&gone.uid, "EXECUTED".into(), crate::drive::Timestamp(5))
        .await
        .unwrap()
        .result;
    let hub = Hub::new();
    let mut changes = hub.subscribe();

    hub.publish(Change::Deleted(gone.uid.clone()));
    // Stale pushes for the deleted object, overtaking nothing any more.
    hub.publish(Change::Content(gone.clone()));
    hub.publish(Change::Metadata(gone.clone()));
    hub.publish(Change::Action {
        uid: gone.uid.clone(),
        history,
    });
    // An unrelated object is unaffected.
    hub.publish(Change::Content(kept.clone()));
    hub.publish(Change::Metadata(kept.clone()));

    let received: Vec<(String, &str)> = std::iter::from_fn(|| changes.try_recv().ok())
        .map(|change| {
            let kind = match &change {
                Change::Content(_) => "content",
                Change::Metadata(_) => "metadata",
                Change::Deleted(_) => "deleted",
                Change::Action { .. } => "action",
            };
            (uid_of(&change).to_owned(), kind)
        })
        .collect();
    assert_eq!(
        received,
        vec![
            (gone.uid.clone(), "deleted"),
            (kept.uid.clone(), "content"),
            (kept.uid.clone(), "metadata"),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_delayed_publication_drops_a_stale_change_too() {
    let store = DriveStore::open_in_memory().unwrap();
    let gone = store
        .insert(NewObject::new(ObjectKind::Notebook, "a"))
        .await
        .unwrap()
        .result;
    let hub = Hub::new();
    let mut changes = hub.subscribe();
    hub.publish_after(
        Duration::from_millis(200),
        vec![Change::Deleted(gone.uid.clone())],
    );
    hub.publish_after(
        Duration::from_millis(200),
        vec![Change::Content(gone.clone())],
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(matches!(changes.try_recv(), Ok(Change::Deleted(uid)) if uid == gone.uid));
    assert!(
        changes.try_recv().is_err(),
        "a stale change followed the delete"
    );
}

#[tokio::test(start_paused = true)]
async fn a_deleted_uid_is_forgotten_after_a_minute() {
    let store = DriveStore::open_in_memory().unwrap();
    let gone = store
        .insert(NewObject::new(ObjectKind::Notebook, "a"))
        .await
        .unwrap()
        .result;
    let hub = Hub::new();
    let mut changes = hub.subscribe();
    hub.publish(Change::Deleted(gone.uid.clone()));
    tokio::time::sleep(Duration::from_secs(59)).await;
    hub.publish(Change::Metadata(gone.clone()));
    tokio::time::sleep(Duration::from_secs(2)).await;
    hub.publish(Change::Content(gone.clone()));
    assert!(matches!(changes.try_recv(), Ok(Change::Deleted(_))));
    assert!(matches!(changes.try_recv(), Ok(Change::Content(object)) if object.uid == gone.uid));
    assert!(changes.try_recv().is_err());
}
