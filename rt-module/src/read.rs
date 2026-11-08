//! One ExeFS file, capped so a huge path cannot be read into memory.

use std::path::Path;

use crate::error::LoadError;
use crate::record::{LayoutEntry, ModuleName};

const SLACK: u64 = 1 << 20;

pub(crate) fn exefs(dir: &Path, entry: &LayoutEntry) -> Result<Vec<u8>, LoadError> {
    let path = dir.join(entry.name.as_str());
    let name = entry.name;
    let meta = std::fs::metadata(&path).map_err(|err| read_err(name, &path, &err))?;
    if !meta.is_file() {
        return Err(LoadError::Read {
            name,
            path,
            detail: "not a file".to_string(),
        });
    }
    let len = meta.len();
    if len < 0x100 {
        return Err(LoadError::Truncated { name });
    }
    let limit = entry.size.saturating_mul(2).saturating_add(SLACK);
    if len > limit {
        return Err(LoadError::TooLarge { name, len });
    }
    std::fs::read(&path).map_err(|err| read_err(name, &path, &err))
}

fn read_err(name: ModuleName, path: &Path, err: &std::io::Error) -> LoadError {
    LoadError::Read {
        name,
        path: path.to_path_buf(),
        detail: err.to_string(),
    }
}
