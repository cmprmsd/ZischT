//! The Drive object store: the server's only persistent state, one SQLite file.

mod clock;
pub mod hub;
mod ids;
mod model;
pub mod ops;
mod schema;
pub mod wire;
pub mod ws;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension, Row};

pub use clock::{Clock, Timestamp};
pub use ids::{is_valid_uid, new_uid};
pub use model::{
    ActionHistory, ActionRecord, Change, DriveError, Mutation, NewObject, ObjectKind, StoredObject,
    UpdateOutcome,
};

const COLUMNS: &str = "uid, kind, format, title, data, ai_document_id, uniqueness_key, client_id, \
                       parent, revision, metadata_ts, trashed_ts, current_editor, actions_ts";

/// Actions kept per object. The terminal shows them only as "N runs in the last
/// day/week/month/year" (`cloud_object/model/actions.rs`), so a count above this
/// shows as this many.
const MAX_ACTIONS_PER_OBJECT: i64 = 100;

struct Inner {
    conn: Mutex<Connection>,
    clock: Clock,
    /// Open edit holds per notebook uid, in memory only (see `hold`). Locked only
    /// while `conn` is locked, after it.
    holds: Mutex<HashMap<String, u32>>,
}

impl Inner {
    /// One edit hold for each committed object created held by its creator.
    /// Called with `conn` locked, after the commit.
    fn count_creator_holds<'a>(&self, created: impl IntoIterator<Item = &'a StoredObject>) {
        let mut holds = self
            .holds
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for object in created.into_iter().filter(|object| object.current_editor) {
            *holds.entry(object.uid.clone()).or_insert(0) += 1;
        }
    }
}

#[derive(Clone)]
pub struct DriveStore {
    inner: Arc<Inner>,
}

impl DriveStore {
    pub fn open(path: &Path) -> Result<DriveStore, DriveError> {
        prepare_file(path)?;
        let conn = Connection::open(path)?;
        // An outside `sqlite3` (a `.backup` while the server runs) may hold a lock
        // for a moment; wait for it rather than fail the request.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        DriveStore::from_connection(conn)
    }

    pub fn open_in_memory() -> Result<DriveStore, DriveError> {
        DriveStore::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(mut conn: Connection) -> Result<DriveStore, DriveError> {
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        schema::migrate(&mut conn)?;
        let floor = schema::clock_floor(&conn)?;
        // Edit holds are not kept across a restart (see `hold`); the stored flags
        // follow them. Cleared without a timestamp: nobody is connected yet.
        conn.execute(
            "UPDATE objects SET current_editor = 0 WHERE current_editor != 0",
            [],
        )?;
        Ok(DriveStore {
            inner: Arc::new(Inner {
                conn: Mutex::new(conn),
                clock: Clock::new(floor),
                holds: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// Runs `work` on a blocking thread with the connection locked.
    async fn run<T, F>(&self, work: F) -> Result<T, DriveError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection, &Clock) -> Result<T, DriveError> + Send + 'static,
    {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let mut conn = inner
                .conn
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            work(&mut conn, &inner.clock)
        })
        .await
        .map_err(|err| DriveError::Storage(format!("storage task failed: {err}")))?
    }

    pub async fn insert(&self, new: NewObject) -> Result<Mutation<StoredObject>, DriveError> {
        let inner = Arc::clone(&self.inner);
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let stored = insert_row(&tx, clock, &new)?;
            tx.commit()?;
            inner.count_creator_holds([&stored]);
            Ok(Mutation {
                result: stored.clone(),
                changes: vec![Change::Content(stored)],
            })
        })
        .await
    }

    /// Creates the objects in one transaction, in order: one failure creates none of them.
    /// An object whose client id is already stored is not created again; the stored object
    /// is returned in its place, so a create repeated after a lost answer has no effect.
    pub async fn insert_all(
        &self,
        objects: Vec<NewObject>,
    ) -> Result<Mutation<Vec<StoredObject>>, DriveError> {
        let inner = Arc::clone(&self.inner);
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let mut stored = Vec::with_capacity(objects.len());
            let mut changes = Vec::new();
            for new in &objects {
                let existing = match &new.client_id {
                    Some(client_id) => tx
                        .query_row(
                            &format!("SELECT {COLUMNS} FROM objects WHERE client_id = ?1"),
                            [client_id],
                            row_to_object,
                        )
                        .optional()?,
                    None => None,
                };
                stored.push(match existing {
                    Some(object) => object,
                    None => {
                        let object = insert_row(&tx, clock, new)?;
                        changes.push(Change::Content(object.clone()));
                        object
                    }
                });
            }
            tx.commit()?;
            // Only the objects created now; one returned for a known client id
            // was counted when it was created.
            inner.count_creator_holds(changes.iter().filter_map(|change| match change {
                Change::Content(object) => Some(object),
                _ => None,
            }));
            Ok(Mutation {
                result: stored,
                changes,
            })
        })
        .await
    }

    /// Records that `uid` was deleted; returns the deletion time.
    pub async fn insert_tombstone(
        &self,
        uid: &str,
        kind: ObjectKind,
    ) -> Result<Timestamp, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let ts = clock.next();
            conn.execute(
                "INSERT OR REPLACE INTO tombstones (uid, kind, deleted_ts) VALUES (?1, ?2, ?3)",
                params![uid, kind.as_str(), ts.0],
            )?;
            Ok(ts)
        })
        .await
    }

    /// The uids among `uids` that have a tombstone.
    pub async fn tombstoned(&self, uids: Vec<String>) -> Result<HashSet<String>, DriveError> {
        self.run(move |conn, _| {
            let mut stmt = conn.prepare("SELECT 1 FROM tombstones WHERE uid = ?1")?;
            let mut found = HashSet::new();
            for uid in uids {
                if stmt.exists([&uid])? {
                    found.insert(uid);
                }
            }
            Ok(found)
        })
        .await
    }

    /// The processed actions of each stored object among `uids` that has any, oldest first.
    pub async fn action_histories(
        &self,
        uids: Vec<String>,
    ) -> Result<Vec<ActionHistory>, DriveError> {
        self.run(move |conn, _| {
            let mut histories = Vec::new();
            for uid in uids {
                histories.extend(history_of(conn, &uid)?);
            }
            Ok(histories)
        })
        .await
    }

    /// A fresh timestamp from the store's clock, for a message that stores nothing
    /// (the websocket's re-poll nudge).
    pub fn now(&self) -> Timestamp {
        self.inner.clock.next()
    }

    pub async fn get(&self, uid: &str) -> Result<Option<StoredObject>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, _| fetch(conn, &uid)).await
    }

    pub async fn all(&self) -> Result<Vec<StoredObject>, DriveError> {
        self.run(|conn, _| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM objects ORDER BY revision, uid"
            ))?;
            let rows = stmt.query_map([], row_to_object)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    /// The live generic string objects of `format`: neither trashed nor inside a trashed or
    /// missing folder, oldest revision first.
    pub async fn live_objects_of_format(
        &self,
        format: &str,
    ) -> Result<Vec<StoredObject>, DriveError> {
        let format = format.to_owned();
        self.run(move |conn, _| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {COLUMNS} FROM objects WHERE kind = ?2 AND format = ?1 AND trashed_ts IS NULL \
                 ORDER BY revision, uid"
            ))?;
            let objects = stmt
                .query_map(params![format, ObjectKind::GenericStringObject.as_str()], row_to_object)?
                .collect::<Result<Vec<_>, _>>()?;
            let mut live = Vec::with_capacity(objects.len());
            for object in objects {
                let visible = match &object.parent {
                    None => true,
                    Some(folder) => visible_folder(conn, folder)?,
                };
                if visible {
                    live.push(object);
                }
            }
            Ok(live)
        })
        .await
    }

    /// Replaces title and data. A set `expected` that differs from the stored revision is
    /// rejected, unless title and data equal the stored ones: then the stored object is
    /// returned as updated, unchanged and with no change to publish.
    pub async fn update_content(
        &self,
        uid: &str,
        kind: ObjectKind,
        expected: Option<Timestamp>,
        title: Option<String>,
        data: String,
    ) -> Result<Mutation<UpdateOutcome>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let Some(stored) = fetch(&tx, &uid)?.filter(|o| o.kind == kind) else {
                return Ok(Mutation {
                    result: UpdateOutcome::NotFound,
                    changes: vec![],
                });
            };
            if expected.is_some_and(|expected| expected != stored.revision) {
                // A save repeated after its answer was lost carries the old revision
                // and the text it already stored: it succeeded, and changes nothing.
                if stored.title == title && stored.data == data {
                    return Ok(Mutation {
                        result: UpdateOutcome::Updated(stored),
                        changes: vec![],
                    });
                }
                return Ok(Mutation {
                    result: UpdateOutcome::Rejected(stored),
                    changes: vec![],
                });
            }
            tx.execute(
                "UPDATE objects SET title = ?2, data = ?3, revision = ?4 WHERE uid = ?1",
                params![uid, title, data, clock.next().0],
            )?;
            let updated = fetch(&tx, &uid)?.ok_or(DriveError::NotFound)?;
            tx.commit()?;
            Ok(Mutation {
                result: UpdateOutcome::Updated(updated.clone()),
                changes: vec![Change::Content(updated)],
            })
        })
        .await
    }

    /// Moves `uid` into `parent` (`None`: the drive root). The metadata timestamp is
    /// bumped; a move to where the object already is changes nothing.
    pub async fn move_to(
        &self,
        uid: &str,
        parent: Option<String>,
    ) -> Result<Mutation<StoredObject>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let object = fetch(&tx, &uid)?.ok_or(DriveError::NotFound)?;
            if let Some(folder) = &parent {
                if kind_of(&tx, folder)? != Some(ObjectKind::Folder) {
                    return Err(DriveError::InvalidParent);
                }
                if subtree(&tx, Seed::One(&uid))?
                    .iter()
                    .any(|(below, _)| below == folder)
                {
                    return Err(DriveError::MoveIntoItself);
                }
            }
            if object.parent == parent {
                return Ok(Mutation {
                    result: object,
                    changes: vec![],
                });
            }
            tx.execute(
                "UPDATE objects SET parent = ?2, metadata_ts = ?3 WHERE uid = ?1",
                params![uid, parent, clock.next().0],
            )?;
            metadata_changed(tx, &uid)
        })
        .await
    }

    /// Marks `uid` trashed; its descendants are shown as trashed by the terminal
    /// without changing (ops §4.2). Trashing a trashed object changes nothing.
    pub async fn trash(&self, uid: &str) -> Result<Mutation<StoredObject>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let object = fetch(&tx, &uid)?.ok_or(DriveError::NotFound)?;
            if object.trashed_ts.is_some() {
                return Ok(Mutation {
                    result: object,
                    changes: vec![],
                });
            }
            let ts = clock.next();
            tx.execute(
                "UPDATE objects SET trashed_ts = ?2, metadata_ts = ?2 WHERE uid = ?1",
                params![uid, ts.0],
            )?;
            metadata_changed(tx, &uid)
        })
        .await
    }

    /// Restores `uid` from the trash. If its parent is gone, or the parent or one of
    /// its ancestors is trashed, the object comes back at the drive root, where the
    /// terminal can show it (ops §10 UNKNOWN 8). Restoring an object that is not
    /// trashed changes nothing.
    pub async fn untrash(&self, uid: &str) -> Result<Mutation<StoredObject>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let object = fetch(&tx, &uid)?.ok_or(DriveError::NotFound)?;
            if object.trashed_ts.is_none() {
                return Ok(Mutation { result: object, changes: vec![] });
            }
            let parent = match &object.parent {
                Some(folder) if visible_folder(&tx, folder)? => Some(folder.clone()),
                _ => None,
            };
            tx.execute(
                "UPDATE objects SET trashed_ts = NULL, parent = ?2, metadata_ts = ?3 WHERE uid = ?1",
                params![uid, parent, clock.next().0],
            )?;
            metadata_changed(tx, &uid)
        })
        .await
    }

    /// Deletes `uid` and every object below it, at any depth, in one transaction, and
    /// leaves a tombstone for each. Returns what was deleted; nothing for a uid the
    /// store does not have.
    pub async fn delete(
        &self,
        uid: &str,
    ) -> Result<Mutation<Vec<(String, ObjectKind)>>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let doomed = subtree(&tx, Seed::One(&uid))?;
            delete_rows(tx, clock, doomed)
        })
        .await
    }

    /// Deletes every trashed object and everything below each of them, in one
    /// transaction, with a tombstone for each.
    pub async fn empty_trash(&self) -> Result<Mutation<Vec<(String, ObjectKind)>>, DriveError> {
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let doomed = subtree(&tx, Seed::Trashed)?;
            delete_rows(tx, clock, doomed)
        })
        .await
    }

    /// Counts one more terminal editing a notebook (`GrabNotebookEditAccess`).
    /// Every terminal is the same user, so the lock cannot tell them apart; the
    /// server counts grabs and give-ups instead, in memory. The stored
    /// `current_editor` flag is set while the count is above 0; only the first
    /// hold changes it (bumping the metadata timestamp).
    pub async fn hold(&self, uid: &str) -> Result<Mutation<StoredObject>, DriveError> {
        let uid = uid.to_owned();
        let inner = Arc::clone(&self.inner);
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let object = fetch(&tx, &uid)?
                .filter(|o| o.kind == ObjectKind::Notebook)
                .ok_or(DriveError::NotFound)?;
            let mut holds = inner
                .holds
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mutation = if object.current_editor {
                Mutation {
                    result: object,
                    changes: vec![],
                }
            } else {
                tx.execute(
                    "UPDATE objects SET current_editor = 1, metadata_ts = ?2 WHERE uid = ?1",
                    params![uid, clock.next().0],
                )?;
                metadata_changed(tx, &uid)?
            };
            *holds.entry(uid).or_insert(0) += 1;
            Ok(mutation)
        })
        .await
    }

    /// Counts one terminal less editing a notebook (`GiveUpNotebookEditAccess`,
    /// never below 0). `result.1` is true while other holds remain; then nothing
    /// changes. The last release clears the stored flag (bumping the metadata
    /// timestamp if it was set).
    pub async fn release(&self, uid: &str) -> Result<Mutation<(StoredObject, bool)>, DriveError> {
        let uid = uid.to_owned();
        let inner = Arc::clone(&self.inner);
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let object = fetch(&tx, &uid)?
                .filter(|o| o.kind == ObjectKind::Notebook)
                .ok_or(DriveError::NotFound)?;
            let mut holds = inner
                .holds
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let count = holds.get(&uid).copied().unwrap_or(0);
            if count > 1 {
                holds.insert(uid, count - 1);
                return Ok(Mutation {
                    result: (object, true),
                    changes: vec![],
                });
            }
            let mutation = if object.current_editor {
                tx.execute(
                    "UPDATE objects SET current_editor = 0, metadata_ts = ?2 WHERE uid = ?1",
                    params![uid, clock.next().0],
                )?;
                let Mutation { result, changes } = metadata_changed(tx, &uid)?;
                Mutation {
                    result: (result, false),
                    changes,
                }
            } else {
                Mutation {
                    result: (object, false),
                    changes: vec![],
                }
            };
            holds.remove(&uid);
            Ok(mutation)
        })
        .await
    }

    /// Forgets every edit hold and clears the stored flags, without a timestamp
    /// (nobody receives a push at that moment), if `nobody_connected()` still
    /// holds once the store is locked; a grab cannot run in between. Called when
    /// the last websocket connection has closed, so that holds left by terminals
    /// that were killed do not hold back pushes for ever. Returns how many flags
    /// were cleared, or `None` when it did nothing.
    pub async fn clear_holds_if(
        &self,
        nobody_connected: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<Option<usize>, DriveError> {
        let inner = Arc::clone(&self.inner);
        self.run(move |conn, _| {
            if !nobody_connected() {
                return Ok(None);
            }
            let mut holds = inner
                .holds
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let cleared = conn.execute(
                "UPDATE objects SET current_editor = 0 WHERE current_editor != 0",
                [],
            )?;
            holds.clear();
            Ok(Some(cleared))
        })
        .await
    }

    /// Records an action the terminal took at `ts` (its own clock), processed now,
    /// and keeps only the object's newest `MAX_ACTIONS_PER_OBJECT` actions (newest
    /// by the order they were recorded). Returns the object's processed history.
    pub async fn record_action(
        &self,
        uid: &str,
        action_type: String,
        ts: Timestamp,
    ) -> Result<Mutation<ActionHistory>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            if kind_of(&tx, &uid)?.is_none() {
                return Err(DriveError::NotFound);
            }
            let processed = clock.next();
            tx.execute(
                "INSERT INTO actions (object_uid, action_type, ts, processed_ts) VALUES (?1, ?2, ?3, ?4)",
                params![uid, action_type, ts.0, processed.0],
            )?;
            tx.execute(
                "DELETE FROM actions WHERE object_uid = ?1 AND rowid NOT IN \
                 (SELECT rowid FROM actions WHERE object_uid = ?1 ORDER BY processed_ts DESC, rowid DESC LIMIT ?2)",
                params![uid, MAX_ACTIONS_PER_OBJECT],
            )?;
            tx.execute("UPDATE objects SET actions_ts = ?2 WHERE uid = ?1", params![uid, processed.0])?;
            let history = history_of(&tx, &uid)?.ok_or(DriveError::NotFound)?;
            tx.commit()?;
            let change = Change::Action { uid, history: history.clone() };
            Ok(Mutation { result: history, changes: vec![change] })
        })
        .await
    }
}

/// Commits `tx` and returns the object's new state as a metadata change.
fn metadata_changed(
    tx: rusqlite::Transaction<'_>,
    uid: &str,
) -> Result<Mutation<StoredObject>, DriveError> {
    let object = fetch(&tx, uid)?.ok_or(DriveError::NotFound)?;
    tx.commit()?;
    Ok(Mutation {
        result: object.clone(),
        changes: vec![Change::Metadata(object)],
    })
}

fn kind_of(conn: &Connection, uid: &str) -> Result<Option<ObjectKind>, DriveError> {
    let kind: Option<String> = conn
        .query_row("SELECT kind FROM objects WHERE uid = ?1", [uid], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(kind.as_deref().and_then(ObjectKind::parse))
}

/// True when `folder` exists and neither it nor any folder above it is trashed or missing.
fn visible_folder(conn: &Connection, folder: &str) -> Result<bool, DriveError> {
    let mut seen = HashSet::new();
    let mut current = folder.to_owned();
    loop {
        if !seen.insert(current.clone()) {
            return Ok(false); // a cycle: never expected, but never loop on one
        }
        let row: Option<(Option<String>, Option<i64>)> = conn
            .query_row(
                "SELECT parent, trashed_ts FROM objects WHERE uid = ?1",
                [&current],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match row {
            None | Some((_, Some(_))) => return Ok(false),
            Some((None, None)) => return Ok(true),
            Some((Some(parent), None)) => current = parent,
        }
    }
}

/// Where a subtree starts.
enum Seed<'a> {
    One(&'a str),
    Trashed,
}

/// The seed objects and every object below them, at any depth, each once.
/// `UNION` (not `UNION ALL`) ends the recursion even if the parents ever formed a cycle.
fn subtree(conn: &Connection, seed: Seed<'_>) -> Result<Vec<(String, ObjectKind)>, DriveError> {
    let (start, arg) = match seed {
        Seed::One(uid) => ("SELECT uid FROM objects WHERE uid = ?1", Some(uid)),
        Seed::Trashed => ("SELECT uid FROM objects WHERE trashed_ts IS NOT NULL", None),
    };
    let sql = format!(
        "WITH RECURSIVE below(uid) AS ({start} \
         UNION SELECT o.uid FROM objects o JOIN below ON o.parent = below.uid) \
         SELECT o.uid, o.kind FROM below JOIN objects o ON o.uid = below.uid"
    );
    let mut stmt = conn.prepare(&sql)?;
    let map =
        |row: &Row<'_>| -> rusqlite::Result<(String, String)> { Ok((row.get(0)?, row.get(1)?)) };
    let rows = match arg {
        Some(uid) => stmt.query_map([uid], map)?.collect::<Result<Vec<_>, _>>()?,
        None => stmt.query_map([], map)?.collect::<Result<Vec<_>, _>>()?,
    };
    rows.into_iter()
        .map(|(uid, kind)| {
            let kind = ObjectKind::parse(&kind)
                .ok_or_else(|| DriveError::Storage("unknown object kind".into()))?;
            Ok((uid, kind))
        })
        .collect()
}

/// Deletes `doomed` with their actions, tombstones each, and commits: all or nothing.
fn delete_rows(
    tx: rusqlite::Transaction<'_>,
    clock: &Clock,
    doomed: Vec<(String, ObjectKind)>,
) -> Result<Mutation<Vec<(String, ObjectKind)>>, DriveError> {
    if doomed.is_empty() {
        return Ok(Mutation {
            result: doomed,
            changes: vec![],
        });
    }
    let ts = clock.next();
    {
        let mut remove = tx.prepare("DELETE FROM objects WHERE uid = ?1")?;
        let mut forget = tx.prepare("DELETE FROM actions WHERE object_uid = ?1")?;
        let mut bury = tx.prepare(
            "INSERT OR REPLACE INTO tombstones (uid, kind, deleted_ts) VALUES (?1, ?2, ?3)",
        )?;
        for (uid, kind) in &doomed {
            remove.execute([uid])?;
            forget.execute([uid])?;
            bury.execute(params![uid, kind.as_str(), ts.0])?;
        }
    }
    tx.commit()?;
    let changes = doomed
        .iter()
        .map(|(uid, _)| Change::Deleted(uid.clone()))
        .collect();
    Ok(Mutation {
        result: doomed,
        changes,
    })
}

/// The processed actions of `uid`, oldest first; `None` if there are none.
fn history_of(conn: &Connection, uid: &str) -> Result<Option<ActionHistory>, DriveError> {
    let mut stmt = conn.prepare_cached(
        "SELECT o.kind, a.action_type, a.ts, a.processed_ts FROM actions a \
         JOIN objects o ON o.uid = a.object_uid \
         WHERE a.object_uid = ?1 AND a.processed_ts IS NOT NULL ORDER BY a.ts, a.processed_ts",
    )?;
    let mut kind = None;
    let mut actions = Vec::new();
    let mut rows = stmt.query([uid])?;
    while let Some(row) = rows.next()? {
        kind = ObjectKind::parse(&row.get::<_, String>(0)?);
        actions.push(ActionRecord {
            action_type: row.get(1)?,
            ts: Timestamp(row.get(2)?),
            processed_ts: Timestamp(row.get(3)?),
        });
    }
    Ok(match (kind, actions.is_empty()) {
        (Some(kind), false) => Some(ActionHistory {
            uid: uid.to_owned(),
            kind,
            actions,
        }),
        _ => None,
    })
}

/// Inserts one object inside an open transaction; the caller commits.
fn insert_row(tx: &Connection, clock: &Clock, new: &NewObject) -> Result<StoredObject, DriveError> {
    if let Some(parent) = &new.parent {
        let kind: Option<String> = tx
            .query_row("SELECT kind FROM objects WHERE uid = ?1", [parent], |r| {
                r.get(0)
            })
            .optional()?;
        if kind.as_deref() != Some(ObjectKind::Folder.as_str()) {
            return Err(DriveError::InvalidParent);
        }
    }
    let ts = clock.next();
    let uid = new_uid();
    let inserted = tx.execute(
        "INSERT INTO objects (uid, kind, format, title, data, ai_document_id, uniqueness_key, \
         client_id, parent, revision, metadata_ts, current_editor) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, ?11)",
        params![
            uid,
            new.kind.as_str(),
            new.format,
            new.title,
            new.data,
            new.ai_document_id,
            new.uniqueness_key,
            new.client_id,
            new.parent,
            ts.0,
            new.held_by_creator
        ],
    );
    match inserted {
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(err, _))
            if err.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            return Err(DriveError::UniqueKeyConflict);
        }
        Err(err) => return Err(err.into()),
    }
    fetch(tx, &uid)?.ok_or(DriveError::NotFound)
}

fn fetch(conn: &Connection, uid: &str) -> Result<Option<StoredObject>, DriveError> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM objects WHERE uid = ?1"),
            [uid],
            row_to_object,
        )
        .optional()?)
}

fn row_to_object(row: &Row<'_>) -> rusqlite::Result<StoredObject> {
    let kind: String = row.get(1)?;
    let ts = |i: usize| row.get::<_, Option<i64>>(i).map(|v| v.map(Timestamp));
    Ok(StoredObject {
        uid: row.get(0)?,
        kind: ObjectKind::parse(&kind).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                "unknown object kind".into(),
            )
        })?,
        format: row.get(2)?,
        title: row.get(3)?,
        data: row.get(4)?,
        ai_document_id: row.get(5)?,
        uniqueness_key: row.get(6)?,
        client_id: row.get(7)?,
        parent: row.get(8)?,
        revision: Timestamp(row.get(9)?),
        metadata_ts: Timestamp(row.get(10)?),
        trashed_ts: ts(11)?,
        current_editor: row.get::<_, i64>(12)? != 0,
        actions_ts: ts(13)?,
    })
}

/// Creates the directory (0700) and the file (0600) so the database is never
/// world-readable. An existing file, and its existing `-wal` and `-shm` files,
/// are set to 0600 too; an existing directory keeps its mode.
fn prepare_file(path: &Path) -> Result<(), DriveError> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let io = |err: std::io::Error| DriveError::Storage(format!("{}: {err}", path.display()));
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(io)?;
    }
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(io)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(io)?;
    // SQLite gives new side files the database file's mode, but existing ones
    // (left by a crash or an outside `sqlite3`) keep theirs; they hold content too.
    for suffix in ["-wal", "-shm"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        let side = std::path::PathBuf::from(side);
        match std::fs::set_permissions(&side, std::fs::Permissions::from_mode(0o600)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(DriveError::Storage(format!("{}: {err}", side.display())));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
