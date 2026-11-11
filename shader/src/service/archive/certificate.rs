//! Checked source-only admissions, not encountered graphics/texture recipes.

use std::fs;
use std::path::Path;

use super::{ArchiveResult, CacheKey, ServiceError};
use crate::{InputId, identity, sha256::sha256};

const MAGIC: &[u8; 8] = b"TKARC001";

fn path(root: &Path, ticket: &CacheKey) -> std::path::PathBuf {
    root.join(format!(
        "{}.source",
        identity::hex_encode(ticket.as_bytes())
    ))
}

pub(super) fn read(root: &Path, ticket: &CacheKey) -> Result<Option<ArchiveResult>, ServiceError> {
    let path = path(root, ticket);
    let data = match fs::read(&path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(bad(format!("read {}: {error}", path.display()))),
    };
    if data.len() < 73
        || data.len() > 8192
        || &data[..8] != MAGIC
        || &data[8..40] != ticket.as_bytes()
    {
        return Err(bad(format!("archive admission header {}", path.display())));
    }
    let end = data.len() - 32;
    if sha256(&data[..end]) != data[end..] {
        return Err(bad(format!(
            "archive admission checksum {}",
            path.display()
        )));
    }
    let payload = &data[41..end];
    Ok(Some(match data[40] {
        0 if payload.len() == 64 => ArchiveResult::Ready {
            key: CacheKey::from(<[u8; 32]>::try_from(&payload[..32]).unwrap()),
            input: InputId::from(<[u8; 32]>::try_from(&payload[32..]).unwrap()),
        },
        kind @ (1 | 2) => {
            let reason = String::from_utf8(payload.to_vec())
                .map_err(|_| bad("archive admission reason encoding".into()))?;
            if kind == 1 {
                ArchiveResult::Deferred(reason)
            } else {
                ArchiveResult::Unsupported(reason)
            }
        }
        _ => return Err(bad("archive admission kind/payload".into())),
    }))
}

pub(super) fn write(
    root: &Path,
    ticket: &CacheKey,
    result: &ArchiveResult,
) -> Result<(), ServiceError> {
    fs::create_dir_all(root).map_err(|e| bad(format!("create archive admissions: {e}")))?;
    let mut data = MAGIC.to_vec();
    data.extend_from_slice(ticket.as_bytes());
    match result {
        ArchiveResult::Ready { key, input } => {
            data.push(0);
            data.extend_from_slice(key.as_bytes());
            data.extend_from_slice(input.as_bytes());
        }
        ArchiveResult::Deferred(reason) | ArchiveResult::Unsupported(reason) => {
            data.push(if matches!(result, ArchiveResult::Deferred(_)) {
                1
            } else {
                2
            });
            // Retain a bounded, valid UTF-8 diagnostic. This limits metadata,
            // never the number of shipped sources classified/prepared.
            data.extend_from_slice(reason.chars().take(1024).collect::<String>().as_bytes());
        }
        ArchiveResult::Failed(error) => return Err(error.clone()),
    }
    data.extend_from_slice(&sha256(&data));
    let path = path(root, ticket);
    if !crate::service::pair::write_atomic(&path, &data) {
        return Err(bad(format!("persist archive admission {}", path.display())));
    }
    Ok(())
}

fn bad(reason: String) -> ServiceError {
    ServiceError::PreparationFailed(reason)
}
