//! One local backing for archive receipts and their exact original inputs.
use crate::ampere::provenance;
use rusqlite::{Connection, OpenFlags, OptionalExtension, limits::Limit, params};
use std::{fs, path::Path, time::Duration};

pub const FILE: &str = "archive-sources.sqlite";
const MAX_SOURCE: i32 = 64 * 1024 * 1024;
pub(super) const MAX_RECEIPT: i32 = 128 * 1024 * 1024;

pub(super) fn writer(root: &Path) -> Result<Connection, String> {
    if platform::native_products_read_only() {
        return Err(
            "archive source store is read-only; prepare this missing or stale archive on the normal profile before using the diagnostic overlay"
                .into(),
        );
    }
    fs::create_dir_all(root).map_err(|e| format!("create archive source directory: {e}"))?;
    let db = open(
        root,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS originals (
            digest BLOB PRIMARY KEY NOT NULL, payload BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS archives (
            name TEXT PRIMARY KEY, key BLOB NOT NULL, payload BLOB NOT NULL
        ) WITHOUT ROWID;",
    )
    .map_err(detail)?;
    Ok(db)
}

fn open(root: &Path, flags: OpenFlags) -> Result<Connection, String> {
    let db = Connection::open_with_flags(root.join(FILE), flags).map_err(detail)?;
    db.busy_timeout(Duration::from_secs(15)).map_err(detail)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_RECEIPT + 4096)
        .map_err(detail)?;
    Ok(db)
}

pub(super) fn reader(root: &Path) -> Result<Option<Connection>, String> {
    match fs::symlink_metadata(root.join(FILE)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("archive source owner: {error}")),
        Ok(metadata) if !metadata.is_file() => return Err("archive source owner not a file".into()),
        Ok(_) => (),
    }
    open(root, OpenFlags::SQLITE_OPEN_READ_ONLY).map(Some)
}

pub(crate) fn read_original(root: &Path, digest: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
    let Some(db) = reader(root)? else {
        return Ok(None);
    };
    db.query_row(
        "SELECT CASE WHEN length(payload) BETWEEN 104 AND ?2 THEN payload END
         FROM originals WHERE digest=?1",
        params![digest, MAX_SOURCE],
        |row| row.get(0),
    )
    .optional()
    .map_err(detail)
}

pub(super) fn retain(
    db: &Connection,
    root: &Path,
    digest: &[u8; 32],
    payload: &[u8],
) -> Result<(), String> {
    // Repair differing stored bytes only from a current original archive. A
    // repaired key revokes the stage pass before the archive transaction commits.
    if db
        .prepare_cached("INSERT OR IGNORE INTO originals(digest,payload) VALUES (?1,?2)")
        .and_then(|mut stmt| stmt.execute(params![digest, payload]))
        .map_err(detail)?
        == 0
        && db
            .prepare_cached("UPDATE originals SET payload=?2 WHERE digest=?1 AND payload<>?2")
            .and_then(|mut stmt| stmt.execute(params![digest, payload]))
            .map_err(detail)?
            != 0
    {
        provenance::invalidate_stage_pass(root)?;
    }
    Ok(())
}

pub(super) fn receipt(
    db: &Connection,
    name: &str,
    key: &[u8; 32],
) -> Result<Option<Vec<u8>>, String> {
    db.query_row(
        "SELECT CASE WHEN length(payload)<=?3 THEN payload END
         FROM archives WHERE name=?1 AND key=?2",
        params![name, key, MAX_RECEIPT],
        |row| row.get(0),
    )
    .optional()
    .map_err(detail)
}

pub(super) fn publish(
    db: &Connection,
    name: &str,
    key: &[u8; 32],
    payload: &[u8],
) -> Result<(), String> {
    db.execute(
        "INSERT OR REPLACE INTO archives(name,key,payload) VALUES (?1,?2,?3)",
        params![name, key, payload],
    )
    .map_err(detail)?;
    Ok(())
}

fn detail(error: rusqlite::Error) -> String {
    format!("archive source database: {error}")
}
