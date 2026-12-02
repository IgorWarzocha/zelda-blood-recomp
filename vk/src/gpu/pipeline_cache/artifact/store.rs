use super::*;
use rusqlite::{Connection, OptionalExtension, limits::Limit, params};
use std::{fs, io, path::PathBuf};

// Per shader bucket, not an archive-size limit. The selected real Graphics
// and Compute sets have sub-MiB buckets; reject a damaged/oversized row before
// allocating or handing it to the driver.
const MAX_BUCKET_BYTES: usize = 64 * 1024 * 1024;

pub(super) struct Store {
    pub(super) path: PathBuf,
    properties: vk::PhysicalDeviceProperties,
    connection: OnceLock<io::Result<Mutex<Connection>>>,
}

impl Store {
    pub(super) fn new(path: PathBuf, properties: vk::PhysicalDeviceProperties) -> Self {
        Self {
            path,
            properties,
            connection: OnceLock::new(),
        }
    }

    fn open(&self) -> io::Result<Mutex<Connection>> {
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let db = Connection::open(&self.path).map_err(io::Error::other)?;
        db.busy_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)?;
        db.set_limit(Limit::SQLITE_LIMIT_LENGTH, MAX_BUCKET_BYTES as i32 + 4096)
            .map_err(io::Error::other)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             CREATE TABLE IF NOT EXISTS bucket (
                 key BLOB PRIMARY KEY NOT NULL CHECK (length(key) = 32),
                 checksum INTEGER NOT NULL,
                 payload BLOB NOT NULL
             ) WITHOUT ROWID;",
        )
        .map_err(io::Error::other)?;
        Ok(Mutex::new(db))
    }

    fn db(&self) -> io::Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .get_or_init(|| self.open())
            .as_ref()
            .map(|db| db.lock().unwrap_or_else(|e| e.into_inner()))
            .map_err(|error| io::Error::other(error.to_string()))
    }

    pub(super) fn load(&self, key: &[u8; 32]) -> io::Result<Option<Vec<u8>>> {
        let row: Option<(i64, Vec<u8>)> = self
            .db()?
            .prepare_cached("SELECT checksum, payload FROM bucket WHERE key = ?1")
            .and_then(|mut query| {
                query
                    .query_row([key.as_slice()], |row| Ok((row.get(0)?, row.get(1)?)))
                    .optional()
            })
            .map_err(io::Error::other)?;
        row.map(|(checksum, payload)| {
            if payload.len() > MAX_BUCKET_BYTES
                || !mapped::device_header(&payload, &self.properties)
                || fingerprint(&payload) as i64 != checksum
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "incompatible or corrupt Vulkan bucket",
                ));
            }
            Ok(payload)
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
                 ON CONFLICT(key) DO UPDATE SET checksum=excluded.checksum, payload=excluded.payload",
            )
            .and_then(|mut statement| statement.execute(params![key.as_slice(), checksum, payload]))
            .map_err(io::Error::other)?;
        Ok(())
    }
}

pub(super) fn snapshot(device: &ash::Device, handle: vk::PipelineCache) -> io::Result<Vec<u8>> {
    let get = device.fp_v1_0().get_pipeline_cache_data;
    let mut size = 0;
    let result = unsafe { get(device.handle(), handle, &mut size, std::ptr::null_mut()) };
    if result != vk::Result::SUCCESS || !(32..=MAX_BUCKET_BYTES).contains(&size) {
        return Err(io::Error::other(format!(
            "Vulkan bucket size query: result={result:?} size={size}"
        )));
    }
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
