//! SQLite schema and migrations, keyed by `PRAGMA user_version`.

use rusqlite::Connection;

use super::clock::Timestamp;
use super::model::DriveError;

pub const SCHEMA_VERSION: i64 = 1;

const SCHEMA_V1: &str = "
CREATE TABLE objects (
    uid TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    format TEXT,
    title TEXT,
    data TEXT NOT NULL,
    ai_document_id TEXT,
    uniqueness_key TEXT,
    client_id TEXT,
    parent TEXT,
    revision INTEGER NOT NULL,
    metadata_ts INTEGER NOT NULL,
    trashed_ts INTEGER,
    current_editor INTEGER NOT NULL DEFAULT 0,
    actions_ts INTEGER
);
CREATE UNIQUE INDEX objects_uniqueness_key ON objects(uniqueness_key) WHERE uniqueness_key IS NOT NULL;
CREATE UNIQUE INDEX objects_client_id ON objects(client_id) WHERE client_id IS NOT NULL;
CREATE INDEX objects_parent ON objects(parent);
CREATE TABLE tombstones (
    uid TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    deleted_ts INTEGER NOT NULL
);
CREATE TABLE actions (
    object_uid TEXT NOT NULL,
    action_type TEXT NOT NULL,
    ts INTEGER NOT NULL,
    processed_ts INTEGER
);
";

/// Brings the database to the current schema; a newer one is refused.
pub fn migrate(conn: &mut Connection) -> Result<(), DriveError> {
    let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if found > SCHEMA_VERSION {
        return Err(DriveError::Storage(format!(
            "database schema version is {found}, but this server only knows version {SCHEMA_VERSION}"
        )));
    }
    if found < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA_V1)?;
        tx.pragma_update(None, "user_version", 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// The greatest server-issued timestamp, so the clock can resume above it. An
/// action's `ts` is the terminal's own clock and is left out: a terminal with a
/// wrong clock must not push the server's into the future.
pub fn clock_floor(conn: &Connection) -> Result<Timestamp, DriveError> {
    let max: i64 = conn.query_row(
        "SELECT MAX(
            (SELECT COALESCE(MAX(MAX(revision, metadata_ts, COALESCE(trashed_ts, 0), COALESCE(actions_ts, 0))), 0) FROM objects),
            (SELECT COALESCE(MAX(deleted_ts), 0) FROM tombstones),
            (SELECT COALESCE(MAX(processed_ts), 0) FROM actions)
        )",
        [],
        |row| row.get(0),
    )?;
    Ok(Timestamp(max))
}
