//! Reading and replacing a settings file.
//!
//! A missing or empty file is an empty document. A non-empty file that cannot
//! be read is left untouched. The replacement is written beside the destination
//! and renamed over it, so a crash keeps the old file or the new one.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const GIB: u64 = 1 << 30;

pub(crate) fn read_loaded(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    if len == 0 || len >= GIB {
        return None;
    }
    let data = fs::read(path).ok()?;
    (data.len() as u64 == len).then_some(data)
}

pub(crate) enum SaveRead {
    Bytes(Vec<u8>),
    Unreadable,
}

pub(crate) fn read_for_save(path: &Path) -> SaveRead {
    match fs::metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => SaveRead::Bytes(Vec::new()),
        Err(_) => SaveRead::Unreadable,
        Ok(meta) if meta.is_dir() || meta.len() == 0 => SaveRead::Bytes(Vec::new()),
        Ok(meta) if meta.len() >= GIB => SaveRead::Unreadable,
        Ok(_) => match fs::read(path) {
            Ok(bytes) => SaveRead::Bytes(bytes),
            Err(_) => SaveRead::Unreadable,
        },
    }
}

pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> bool {
    if !replaceable(path) {
        return false;
    }
    static TOKEN: AtomicU64 = AtomicU64::new(0);
    let tmp = PathBuf::from(format!(
        "{}.{}.{}.tmp",
        path.display(),
        std::process::id(),
        TOKEN.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = match File::create(&tmp) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let wrote = file.write_all(data).is_ok() && file.sync_all().is_ok();
    drop(file);
    if !wrote || fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    sync_parent(path);
    true
}

fn replaceable(path: &Path) -> bool {
    match path.metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
        Ok(meta) => !meta.permissions().readonly(),
    }
}

fn sync_parent(path: &Path) {
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    let dir = parent.unwrap_or_else(|| Path::new("."));
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

pub(crate) fn ini_beside_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    Some(dir.join("totk.ini"))
}
