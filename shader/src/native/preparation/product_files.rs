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
    sync::OnceLock,
    time::Duration,
};

pub const NATIVE_PRODUCTS: &str = "native-products.sqlite";
const NATIVE_PRODUCTS_PREFIX: &str = "native-products-";
const NATIVE_PRODUCTS_SUFFIX: &str = ".sqlite";
/// Keep current active compiler store plus at most 1 previous compiler store.
const KEEP_PREVIOUS_NATIVE_PRODUCTS: usize = 1;
type Owner = (u64, u64);

/// Filename of the compiler-versioned native product store for the current
/// `compiler_identity()` (16 hex chars).
pub fn native_products_filename() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let id = super::compiler_identity();
        let tag = &id[..id.len().min(16)];
        format!("{NATIVE_PRODUCTS_PREFIX}{tag}{NATIVE_PRODUCTS_SUFFIX}")
    })
}

/// Active native product database path under `root`. Prefers the current
/// compiler-versioned file when present; falls back to legacy unversioned
/// `native-products.sqlite` only when the versioned file does not yet exist
/// (so unchanged-compiler runs preserve existing receipts without recompiling).
pub fn native_products_path(root: &Path) -> PathBuf {
    let versioned = root.join(native_products_filename());
    if fs::symlink_metadata(&versioned).is_ok() {
        return versioned;
    }
    let legacy = root.join(NATIVE_PRODUCTS);
    if fs::symlink_metadata(&legacy).is_ok() {
        return legacy;
    }
    versioned
}

// Keep changed diagnostic records loose in the private upper.
use platform::native_products_read_only as read_only;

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
    if read_only() {
        return Ok(());
    }
    let active_name = native_products_filename();
    let target = root.join(active_name);
    if backing_at(&target)?.is_some() {
        prune_old_native_products(root, active_name);
        return Ok(());
    }
    let db = open(&target, true, true)?;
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
    .map_err(detail)?;
    drop(db);
    prune_old_native_products(root, active_name);
    Ok(())
}

/// Keep the active compiler store plus at most `KEEP_PREVIOUS_NATIVE_PRODUCTS`
/// most recently modified older store; unlink superseded stores and their
/// `-wal`/`-shm` sidecars without `VACUUM`.
fn prune_old_native_products(root: &Path, active_name: &str) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut others: Vec<((i64, i64), String)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name == active_name {
            continue;
        }
        let is_store = name == NATIVE_PRODUCTS
            || (name.starts_with(NATIVE_PRODUCTS_PREFIX) && name.ends_with(NATIVE_PRODUCTS_SUFFIX));
        if !is_store {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        others.push(((meta.mtime(), meta.mtime_nsec()), name));
    }
    if others.len() <= KEEP_PREVIOUS_NATIVE_PRODUCTS {
        return;
    }
    others.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, old_name) in others.into_iter().skip(KEEP_PREVIOUS_NATIVE_PRODUCTS) {
        let mut removed_bytes = 0u64;
        for suffix in ["", "-wal", "-shm"] {
            let candidate = root.join(format!("{old_name}{suffix}"));
            let len = fs::symlink_metadata(&candidate).map_or(0, |m| m.len());
            match fs::remove_file(&candidate) {
                Ok(()) => removed_bytes = removed_bytes.saturating_add(len),
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => eprintln!(
                    "shader: failed to prune old native product file {}: {err}",
                    candidate.display()
                ),
            }
        }
        if removed_bytes != 0 {
            eprintln!(
                "shader: pruned superseded native product store {old_name} ({:.1} MiB freed)",
                removed_bytes as f64 / (1024.0 * 1024.0),
            );
        }
    }
}

/// Full pass publication must not outlive the products it names after loss
/// of unsynced writes. Ordinary individual additions are restartable work.
pub fn seal_native_products(root: &Path) -> Result<(), String> {
    if read_only() {
        return Ok(());
    }
    let Some((path, owner)) = backing(root)? else {
        return Ok(());
    };
    with_db(&path, owner, true, |db| {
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
    let Some((db_path, owner)) = backing(root)? else {
        return Ok(None);
    };
    with_db(&db_path, owner, false, |db| {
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
    let Some((db_path, owner)) = backing(root)? else {
        return provenance::publish_stage_product(root, path, payload);
    };
    with_db(&db_path, owner, true, |db| {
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

fn backing_at(path: &Path) -> Result<Option<Owner>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some((meta.dev(), meta.ino()))),
        Ok(_) => Err("native product backing is not a regular file".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("native product backing: {e}")),
    }
}

fn backing(root: &Path) -> Result<Option<(PathBuf, Owner)>, String> {
    let path = native_products_path(root);
    Ok(backing_at(&path)?.map(|owner| (path, owner)))
}

struct Handle {
    path: PathBuf,
    owner: Owner,
    writable: bool,
    db: Connection,
}

fn with_db<T>(
    path: &Path,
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
            .is_some_and(|h| h.path == path && h.owner == owner && (h.writable || !writable))
        {
            drop(handle.take());
            *handle = Some(Handle {
                path: path.to_path_buf(),
                owner,
                writable,
                db: open(path, writable, false)?,
            });
        }
        work(&mut handle.as_mut().expect("native product handle").db)
    })
}

fn open(path: &Path, writable: bool, create: bool) -> Result<Connection, String> {
    let mut flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    if create {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let db = Connection::open_with_flags(path, flags).map_err(detail)?;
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
