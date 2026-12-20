//! The Drive object store: the server's only persistent state, one SQLite file.

mod clock;
mod ids;
mod model;
pub mod ops;
mod schema;
pub mod wire;

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension, Row};

pub use clock::{Clock, Timestamp};
pub use ids::{is_valid_uid, new_uid};
pub use model::{ActionHistory, ActionRecord, DriveError, NewObject, ObjectKind, StoredObject, UpdateOutcome};

const COLUMNS: &str = "uid, kind, format, title, data, ai_document_id, uniqueness_key, client_id, \
                       parent, revision, metadata_ts, trashed_ts, current_editor, actions_ts";

struct Inner {
    conn: Mutex<Connection>,
    clock: Clock,
}

#[derive(Clone)]
pub struct DriveStore {
    inner: Arc<Inner>,
}

impl DriveStore {
    pub fn open(path: &Path) -> Result<DriveStore, DriveError> {
        prepare_file(path)?;
        let conn = Connection::open(path)?;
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
        Ok(DriveStore {
            inner: Arc::new(Inner { conn: Mutex::new(conn), clock: Clock::new(floor) }),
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
            let mut conn = inner.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            work(&mut conn, &inner.clock)
        })
        .await
        .map_err(|err| DriveError::Storage(format!("storage task failed: {err}")))?
    }

    pub async fn insert(&self, new: NewObject) -> Result<StoredObject, DriveError> {
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let stored = insert_row(&tx, clock, &new)?;
            tx.commit()?;
            Ok(stored)
        })
        .await
    }

    /// Creates the objects in one transaction, in order: one failure creates none of them.
    /// An object whose client id is already stored is not created again; the stored object
    /// is returned in its place, so a create repeated after a lost answer has no effect.
    pub async fn insert_all(&self, objects: Vec<NewObject>) -> Result<Vec<StoredObject>, DriveError> {
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let mut stored = Vec::with_capacity(objects.len());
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
                    None => insert_row(&tx, clock, new)?,
                });
            }
            tx.commit()?;
            Ok(stored)
        })
        .await
    }

    /// Records that `uid` was deleted; returns the deletion time.
    pub async fn insert_tombstone(&self, uid: &str, kind: ObjectKind) -> Result<Timestamp, DriveError> {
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
    pub async fn action_histories(&self, uids: Vec<String>) -> Result<Vec<ActionHistory>, DriveError> {
        self.run(move |conn, _| {
            let mut stmt = conn.prepare(
                "SELECT o.kind, a.action_type, a.ts, a.processed_ts FROM actions a \
                 JOIN objects o ON o.uid = a.object_uid \
                 WHERE a.object_uid = ?1 AND a.processed_ts IS NOT NULL ORDER BY a.ts, a.processed_ts",
            )?;
            let mut histories = Vec::new();
            for uid in uids {
                let mut kind = None;
                let mut actions = Vec::new();
                let mut rows = stmt.query([&uid])?;
                while let Some(row) = rows.next()? {
                    kind = ObjectKind::parse(&row.get::<_, String>(0)?);
                    actions.push(ActionRecord {
                        action_type: row.get(1)?,
                        ts: Timestamp(row.get(2)?),
                        processed_ts: Timestamp(row.get(3)?),
                    });
                }
                if let (Some(kind), false) = (kind, actions.is_empty()) {
                    histories.push(ActionHistory { uid, kind, actions });
                }
            }
            Ok(histories)
        })
        .await
    }

    pub async fn get(&self, uid: &str) -> Result<Option<StoredObject>, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, _| fetch(conn, &uid)).await
    }

    pub async fn all(&self) -> Result<Vec<StoredObject>, DriveError> {
        self.run(|conn, _| {
            let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM objects ORDER BY revision, uid"))?;
            let rows = stmt.query_map([], row_to_object)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
    }

    /// Replaces title and data. A set `expected` that differs from the stored revision is rejected.
    pub async fn update_content(
        &self,
        uid: &str,
        kind: ObjectKind,
        expected: Option<Timestamp>,
        title: Option<String>,
        data: String,
    ) -> Result<UpdateOutcome, DriveError> {
        let uid = uid.to_owned();
        self.run(move |conn, clock| {
            let tx = conn.transaction()?;
            let Some(stored) = fetch(&tx, &uid)?.filter(|o| o.kind == kind) else {
                return Ok(UpdateOutcome::NotFound);
            };
            if expected.is_some_and(|expected| expected != stored.revision) {
                return Ok(UpdateOutcome::Rejected(stored));
            }
            tx.execute(
                "UPDATE objects SET title = ?2, data = ?3, revision = ?4 WHERE uid = ?1",
                params![uid, title, data, clock.next().0],
            )?;
            let updated = fetch(&tx, &uid)?.ok_or(DriveError::NotFound)?;
            tx.commit()?;
            Ok(UpdateOutcome::Updated(updated))
        })
        .await
    }
}

/// Inserts one object inside an open transaction; the caller commits.
fn insert_row(tx: &Connection, clock: &Clock, new: &NewObject) -> Result<StoredObject, DriveError> {
    if let Some(parent) = &new.parent {
        let kind: Option<String> = tx
            .query_row("SELECT kind FROM objects WHERE uid = ?1", [parent], |r| r.get(0))
            .optional()?;
        if kind.as_deref() != Some(ObjectKind::Folder.as_str()) {
            return Err(DriveError::InvalidParent);
        }
    }
    let ts = clock.next();
    let uid = new_uid();
    let inserted = tx.execute(
        "INSERT INTO objects (uid, kind, format, title, data, ai_document_id, uniqueness_key, \
         client_id, parent, revision, metadata_ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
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
            ts.0
        ],
    );
    match inserted {
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(err, _)) if err.code == rusqlite::ErrorCode::ConstraintViolation => {
            return Err(DriveError::UniqueKeyConflict);
        }
        Err(err) => return Err(err.into()),
    }
    fetch(tx, &uid)?.ok_or(DriveError::NotFound)
}

fn fetch(conn: &Connection, uid: &str) -> Result<Option<StoredObject>, DriveError> {
    Ok(conn
        .query_row(&format!("SELECT {COLUMNS} FROM objects WHERE uid = ?1"), [uid], row_to_object)
        .optional()?)
}

fn row_to_object(row: &Row<'_>) -> rusqlite::Result<StoredObject> {
    let kind: String = row.get(1)?;
    let ts = |i: usize| row.get::<_, Option<i64>>(i).map(|v| v.map(Timestamp));
    Ok(StoredObject {
        uid: row.get(0)?,
        kind: ObjectKind::parse(&kind).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, "unknown object kind".into())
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

/// Creates the directory (0700) and the file (0600) so the database is never world-readable.
fn prepare_file(path: &Path) -> Result<(), DriveError> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let io = |err: std::io::Error| DriveError::Storage(format!("{}: {err}", path.display()));
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(io)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(io)?;
    Ok(())
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
