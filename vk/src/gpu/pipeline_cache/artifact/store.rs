use super::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, limits::Limit, params};
use std::{
    collections::BTreeMap,
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// Keep the active Vulkan driver identity plus at most 1 previous identity.
const KEEP_PREVIOUS_IDENTITIES: usize = 1;

// Per shader bucket, not an archive-size limit. The selected real Graphics
// and Compute sets have sub-MiB buckets; reject a damaged/oversized row before
// allocating or handing it to the driver.
const MAX_BUCKET_BYTES: usize = 64 * 1024 * 1024;

pub(super) struct Store {
    pub(super) path: PathBuf,
    pub(super) read_only: bool,
    properties: vk::PhysicalDeviceProperties,
    connection: OnceLock<io::Result<Mutex<Connection>>>,
}

impl Store {
    pub(super) fn new(path: PathBuf, properties: vk::PhysicalDeviceProperties) -> Self {
        Self {
            path,
            read_only: platform::native_products_read_only(),
            properties,
            connection: OnceLock::new(),
        }
    }

    fn open(&self) -> io::Result<Mutex<Connection>> {
        let mut db = if self.read_only {
            // Opening the merged path RW would copy the lower DB into the upper.
            fs::metadata(&self.path)?;
            Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        } else {
            if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            Connection::open(&self.path)
        }
        .map_err(io::Error::other)?;
        db.busy_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_BUCKET_BYTES as i32 + 4096)
            .map_err(io::Error::other)?;
        if self.read_only {
            return Ok(Mutex::new(db));
        }
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty())
            && let Some(active) = self
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(identity_prefix)
        {
            prune_old_identities(parent, active);
        }
        Self::init_schema(&mut db).map_err(io::Error::other)?;
        Ok(Mutex::new(db))
    }

    fn init_schema(db: &mut Connection) -> rusqlite::Result<()> {
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // The old domain cascade checked every member against the multi-GiB
        // bucket tree on a single live shader replacement. Keep the exact
        // reverse index, but retire stale links only at offline seal.
        let migrate = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_list('member'))",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if migrate {
            tx.execute_batch(
                "DROP TRIGGER IF EXISTS bucket_replaced;
                 DROP TRIGGER IF EXISTS bucket_removed;
                 DROP INDEX IF EXISTS member_domain;
                 ALTER TABLE member RENAME TO previous_member;",
            )?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS bucket (
                 key BLOB PRIMARY KEY NOT NULL CHECK (length(key) = 32),
                 checksum INTEGER NOT NULL,
                 payload BLOB NOT NULL
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS domain (
                 key BLOB PRIMARY KEY NOT NULL CHECK (length(key) = 32),
                 hits INTEGER NOT NULL CHECK (hits > 0)
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS member (
                 bucket_key BLOB NOT NULL,
                 domain_key BLOB NOT NULL,
                 PRIMARY KEY (bucket_key, domain_key)
             ) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS member_domain ON member (domain_key);
             CREATE TRIGGER IF NOT EXISTS bucket_replaced BEFORE UPDATE ON bucket BEGIN
                 DELETE FROM domain WHERE key IN (
                     SELECT domain_key FROM member WHERE bucket_key = OLD.key
                 );
             END;
             CREATE TRIGGER IF NOT EXISTS bucket_removed BEFORE DELETE ON bucket BEGIN
                 DELETE FROM domain WHERE key IN (
                     SELECT domain_key FROM member WHERE bucket_key = OLD.key
                 );
             END;",
        )?;
        if migrate {
            tx.execute_batch(
                "INSERT INTO member SELECT bucket_key, domain_key FROM previous_member;
                 DROP TABLE previous_member;",
            )?;
        }
        tx.commit()
    }

    fn db(&self) -> io::Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .get_or_init(|| self.open())
            .as_ref()
            .map(|db| db.lock().unwrap_or_else(|e| e.into_inner()))
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))
    }

    pub(super) fn load(&self, key: &[u8; 32]) -> io::Result<Option<(i64, Vec<u8>)>> {
        let db = match self.db() {
            Err(error) if self.read_only && error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            db => db?,
        };
        let row: Option<(i64, Vec<u8>)> = db
            .prepare_cached("SELECT checksum, payload FROM bucket WHERE key = ?1")
            .and_then(|mut query| {
                query
                    .query_row([key.as_slice()], |row| Ok((row.get(0)?, row.get(1)?)))
                    .optional()
            })
            .map_err(io::Error::other)?;
        drop(db);
        row.map(|(checksum, payload)| {
            if payload.len() > MAX_BUCKET_BYTES
                || !mapped::device_header(&payload, &self.properties)
                || fingerprint(&payload) as i64 != checksum
            {
                // Stop future launches trusting a domain that names this row.
                // Only delete the generation we actually rejected.
                if !self.read_only {
                    self.db()?
                        .execute(
                            "DELETE FROM bucket WHERE key = ?1 AND checksum = ?2",
                            params![key.as_slice(), checksum],
                        )
                        .map_err(io::Error::other)?;
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "incompatible or corrupt Vulkan bucket",
                ));
            }
            Ok((checksum, payload))
        })
        .transpose()
    }

    pub(super) fn save(&self, key: &[u8; 32], payload: &[u8]) -> io::Result<()> {
        if payload.len() > MAX_BUCKET_BYTES || !mapped::device_header(payload, &self.properties) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid driver snapshot",
            ));
        }
        let checksum = fingerprint(payload) as i64;
        // One autocommitted statement; a failed write leaves the old complete
        // bucket. All driver calls take place outside this connection lease.
        self.db()?
            .prepare_cached(
                "INSERT INTO bucket (key, checksum, payload) VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET checksum=excluded.checksum, payload=excluded.payload
                 WHERE bucket.checksum != excluded.checksum OR bucket.payload != excluded.payload",
            )
            .and_then(|mut statement| statement.execute(params![key.as_slice(), checksum, payload]))
            .map_err(io::Error::other)?;
        Ok(())
    }

    pub(super) fn verified(&self, domain: &[u8; 32]) -> io::Result<Option<usize>> {
        self.db()?
            .prepare_cached("SELECT hits FROM domain WHERE key = ?1")
            .and_then(|mut query| {
                query
                    .query_row([domain.as_slice()], |row| row.get::<_, i64>(0))
                    .optional()
            })
            .map(|hits| {
                hits.and_then(|hits| usize::try_from(hits).ok())
                    .filter(|&hits| hits != 0)
            })
            .map_err(io::Error::other)
    }

    pub(super) fn seal(
        &self,
        domain: &[u8; 32],
        hits: usize,
        members: impl IntoIterator<Item = ([u8; 32], i64)>,
    ) -> io::Result<bool> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        tx.execute("DELETE FROM domain WHERE key = ?1", [domain.as_slice()])
            .map_err(io::Error::other)?;
        // Only the domain row grants reuse. Remove old links before
        // republishing, along with links invalidated by other bucket edits.
        tx.execute(
            "DELETE FROM member WHERE domain_key IN (
                 SELECT domain_key FROM member EXCEPT SELECT key FROM domain
             )",
            [],
        )
        .map_err(io::Error::other)?;
        let hits = i64::try_from(hits).map_err(io::Error::other)?;
        tx.execute(
            "INSERT INTO domain VALUES (?1, ?2)",
            params![domain.as_slice(), hits],
        )
        .map_err(io::Error::other)?;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO member (bucket_key, domain_key)
                 SELECT key, ?1 FROM bucket WHERE key = ?2 AND checksum = ?3",
                )
                .map_err(io::Error::other)?;
            for (key, checksum) in members {
                let inserted = insert
                    .execute(params![domain.as_slice(), key.as_slice(), checksum])
                    .map_err(io::Error::other)?;
                if inserted != 1 {
                    // Drop rolls back the entire receipt and its members.
                    return Ok(false);
                }
            }
        }
        tx.commit().map_err(io::Error::other)?;
        Ok(true)
    }
}

pub(super) fn snapshot_size(device: &ash::Device, handle: vk::PipelineCache) -> io::Result<usize> {
    let mut size = 0;
    let get = device.fp_v1_0().get_pipeline_cache_data;
    let result = unsafe { get(device.handle(), handle, &mut size, std::ptr::null_mut()) };
    if result != vk::Result::SUCCESS || !(32..=MAX_BUCKET_BYTES).contains(&size) {
        return Err(io::Error::other(format!(
            "Vulkan bucket size query: result={result:?} size={size}"
        )));
    }
    Ok(size)
}

pub(super) fn snapshot(device: &ash::Device, handle: vk::PipelineCache) -> io::Result<Vec<u8>> {
    let get = device.fp_v1_0().get_pipeline_cache_data;
    let mut size = snapshot_size(device, handle)?;
    let mut data = Vec::<u8>::new();
    data.try_reserve_exact(size).map_err(io::Error::other)?;
    let result = unsafe { get(device.handle(), handle, &mut size, data.as_mut_ptr().cast()) };
    if result != vk::Result::SUCCESS || !(32..=data.capacity()).contains(&size) {
        return Err(io::Error::other(format!(
            "Vulkan bucket snapshot: result={result:?} size={size} capacity={}",
            data.capacity(),
        )));
    }
    unsafe { data.set_len(size) };
    Ok(data)
}

fn identity_prefix(name: &str) -> Option<&str> {
    if !name.starts_with("v1-") {
        return None;
    }
    for suffix in [
        ".artifacts.sqlite3-wal",
        ".artifacts.sqlite3-shm",
        ".artifacts.sqlite3-journal",
        ".artifacts.sqlite3",
        ".utility.bin",
        ".artifacts",
        ".bin",
    ] {
        if let Some(prefix) = name.strip_suffix(suffix) {
            return (!prefix.is_empty()).then_some(prefix);
        }
    }
    None
}

/// Remove obsolete pre-SQLite `.artifacts/` directories and unlink any Vulkan
/// driver identity older than current + `KEEP_PREVIOUS_IDENTITIES` (by mtime).
/// Never truncates live inodes; runs outside merge leases on writable store open.
fn prune_old_identities(dir: &Path, active_prefix: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    struct Group {
        mtime: (i64, i64),
        files: Vec<PathBuf>,
    }
    let mut others: BTreeMap<String, Group> = BTreeMap::new();
    let mut legacy_dirs: Vec<PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(prefix) = identity_prefix(&name) else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() {
            continue;
        }
        if meta.is_dir() && name.ends_with(".artifacts") {
            legacy_dirs.push(path);
            continue;
        }
        if prefix == active_prefix || !meta.is_file() {
            continue;
        }
        let mtime = (meta.mtime(), meta.mtime_nsec());
        let group = others.entry(prefix.to_owned()).or_insert_with(|| Group {
            mtime,
            files: Vec::new(),
        });
        if mtime > group.mtime {
            group.mtime = mtime;
        }
        group.files.push(path);
    }

    for legacy_dir in legacy_dirs {
        match fs::remove_dir_all(&legacy_dir) {
            Ok(()) => eprintln!(
                "vk.pipeline_cache pruned legacy artifact directory {}",
                legacy_dir.display()
            ),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => eprintln!(
                "vk.pipeline_cache failed to prune legacy directory {}: {err}",
                legacy_dir.display()
            ),
        }
    }

    if others.len() <= KEEP_PREVIOUS_IDENTITIES {
        return;
    }
    let mut ranked: Vec<(String, Group)> = others.into_iter().collect();
    ranked.sort_unstable_by(|a, b| b.1.mtime.cmp(&a.1.mtime).then_with(|| a.0.cmp(&b.0)));
    for (prefix, group) in ranked.into_iter().skip(KEEP_PREVIOUS_IDENTITIES) {
        let mut freed = 0u64;
        for file in group.files {
            let len = fs::symlink_metadata(&file).map_or(0, |m| m.len());
            match fs::remove_file(&file) {
                Ok(()) => freed = freed.saturating_add(len),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => eprintln!(
                    "vk.pipeline_cache failed to prune {}: {err}",
                    file.display()
                ),
            }
        }
        if freed != 0 {
            eprintln!(
                "vk.pipeline_cache pruned superseded driver identity {prefix} ({:.1} MiB freed)",
                freed as f64 / (1024.0 * 1024.0),
            );
        }
    }
}
