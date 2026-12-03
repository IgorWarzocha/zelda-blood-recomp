//! Storage for the existing checked stage and classification record codecs.
use crate::ampere::provenance;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, limits::Limit, params,
};
use std::{
    cell::RefCell,
    fs,
    io::{ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};

pub const NATIVE_PRODUCTS: &str = "native-products.sqlite";
type Owner = (u64, u64);

fn read_only() -> bool {
    // Overlay diagnostics lease their canonical lower read-only. Put changed
    // records in the small private upper, not a copy-up of the whole database.
    static READ_ONLY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *READ_ONLY.get_or_init(|| {
        std::env::var_os("ZELDA_NATIVE_PRODUCTS_READ_ONLY").as_deref() == Some("1".as_ref())
    })
}

#[derive(Clone, Copy)]
pub(in crate::native) enum Kind {
    Artifact = 0,
    Eligibility = 1,
}

impl Kind {
    fn limit(self) -> u64 {
        match self {
            Self::Artifact => 64 * 1024 * 1024,
            Self::Eligibility => 4096,
        }
    }
}

pub fn initialize_native_products(root: &Path) -> Result<(), String> {
    if read_only() || backing(root)?.is_some() {
        return Ok(());
    }
    let db = open(root, true, true)?;
    let journal = db
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0))
        .map_err(detail)?;
    if journal != "wal" {
        return Err("native product store did not enable WAL".into());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS products (
            kind INTEGER NOT NULL, digest BLOB NOT NULL, payload BLOB NOT NULL,
            PRIMARY KEY (kind, digest)
        );",
    )
    .map_err(detail)
}

/// Full pass publication must not outlive the products it names after loss
/// of unsynced writes. Ordinary individual additions are restartable work.
pub fn seal_native_products(root: &Path) -> Result<(), String> {
    if read_only() {
        return Ok(());
    }
    let Some(owner) = backing(root)? else {
        return Ok(());
    };
    with_db(root, owner, true, |db| {
        let (busy, logged, saved): (i64, i64, i64) = db
            .query_row("PRAGMA wal_checkpoint(FULL)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(detail)?;
        if busy != 0 || logged != saved {
            return Err("archive stage pass could not seal the native product database".into());
        }
        Ok(())
    })
}

pub(in crate::native) fn read(
    root: &Path,
    path: &Path,
    kind: Kind,
    key: &[u8; 32],
) -> Result<Option<Vec<u8>>, String> {
    // Preserve exact legacy records and explicit private diagnostic overrides.
    // A failed checked loose record is a failure, never a hidden DB hit.
    match fs::File::open(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(kind.limit() + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            return Ok(Some(bytes));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(format!("read {}: {error}", path.display())),
    }
    let Some(owner) = backing(root)? else {
        return Ok(None);
    };
    with_db(root, owner, false, |db| {
        db.prepare_cached(
            "SELECT CASE WHEN length(payload)<=?3 THEN payload END
             FROM products WHERE kind=?1 AND digest=?2",
        )
        .and_then(|mut stmt| {
            stmt.query_row(params![kind as i64, key, kind.limit() as i64], |r| r.get(0))
                .optional()
        })
        .map_err(detail)
    })
}

pub(in crate::native) fn publish(
    root: &Path,
    path: &Path,
    kind: Kind,
    key: &[u8; 32],
    payload: &[u8],
) -> Result<(), String> {
    if payload.len() as u64 > kind.limit() {
        return Err("native product exceeds persistence limit".into());
    }
    if read_only() || path.try_exists().map_err(|e| e.to_string())? {
        return provenance::publish_stage_product(root, path, payload);
    }
    let Some(owner) = backing(root)? else {
        return provenance::publish_stage_product(root, path, payload);
    };
    with_db(root, owner, true, |db| {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(detail)?;
        if tx
            .prepare_cached("INSERT OR IGNORE INTO products VALUES (?1,?2,?3)")
            .and_then(|mut stmt| stmt.execute(params![kind as i64, key, payload]))
            .map_err(detail)?
            == 0
            && tx
                .prepare_cached(
                    "UPDATE products SET payload=?3 WHERE kind=?1 AND digest=?2 AND payload<>?3",
                )
                .and_then(|mut stmt| stmt.execute(params![kind as i64, key, payload]))
                .map_err(detail)?
                != 0
        {
            provenance::invalidate_stage_pass(root)?;
            // Do not let a durable row replacement outlive a lost unlink.
            fs::File::open(root)
                .and_then(|directory| directory.sync_all())
                .map_err(|error| format!("seal native stage pass revocation: {error}"))?;
        }
        tx.commit().map_err(detail)
    })
}

fn backing(root: &Path) -> Result<Option<Owner>, String> {
    match fs::symlink_metadata(root.join(NATIVE_PRODUCTS)) {
        Ok(meta) if meta.is_file() => Ok(Some((meta.dev(), meta.ino()))),
        Ok(_) => Err("native product backing is not a regular file".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("native product backing: {e}")),
    }
}

struct Handle {
    root: PathBuf,
    owner: Owner,
    writable: bool,
    db: Connection,
}

fn with_db<T>(
    root: &Path,
    owner: Owner,
    writable: bool,
    work: impl FnOnce(&mut Connection) -> Result<T, String>,
) -> Result<T, String> {
    thread_local! {
        static HANDLE: RefCell<Option<Handle>> = const { RefCell::new(None) };
    }
    HANDLE.with(|cell| {
        let mut handle = cell.borrow_mut();
        if !handle
            .as_ref()
            .is_some_and(|h| h.root == root && h.owner == owner && (h.writable || !writable))
        {
            drop(handle.take());
            *handle = Some(Handle {
                root: root.to_path_buf(),
                owner,
                writable,
                db: open(root, writable, false)?,
            });
        }
        work(&mut handle.as_mut().expect("native product handle").db)
    })
}

fn open(root: &Path, writable: bool, create: bool) -> Result<Connection, String> {
    let mut flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(root.join(NATIVE_PRODUCTS), flags).map_err(detail)?;
    db.busy_timeout(Duration::from_secs(30)).map_err(detail)?;
    db.set_limit(
        Limit::SQLITE_LIMIT_LENGTH,
        Kind::Artifact.limit() as i32 + 4096,
    )
    .map_err(detail)?;
    if writable {
        db.pragma_update(None, "synchronous", "NORMAL")
            .map_err(detail)?;
    }
    Ok(db)
}

fn detail(error: rusqlite::Error) -> String {
    format!("native product database: {error}")
}
