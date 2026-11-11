//! Complete masked-ID dependencies in `.in`; full-Answers source recipes live
//! independently in `variants` and are prepared alongside these dependencies.
//! No recency index or work budget may silently omit a known recipe dependency.
//! Owning schema migration explicitly invalidates obsolete derived profiles;
//! validated current exact recipe dependencies are protected from that pruning.

use std::fs;
use std::path::Path;

use super::error::ServiceError;
use crate::identity;
use crate::types::InputId;

// Native program ingestion permits at most 4 MiB code plus its c1 copy and
// control/answers. This is a malformed-file guard, not a preparation budget.
pub(crate) const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn known_inputs(dir: &Path) -> Result<Vec<InputId>, ServiceError> {
    if dir.as_os_str().is_empty() {
        return Err(ServiceError::NoCache);
    }
    let path = dir.join("in");
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(ServiceError::PreparationFailed(format!(
                "read {}: {err}",
                path.display()
            )));
        }
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            ServiceError::PreparationFailed(format!("read {} entry: {err}", path.display()))
        })?;
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".in")) else {
            continue;
        };
        let id = identity::parse_hex32(stem)
            .map(InputId::from)
            .ok_or_else(|| {
                ServiceError::PreparationFailed(format!(
                    "invalid source manifest entry {}",
                    entry.path().display()
                ))
            })?;
        ids.push(id);
    }
    ids.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    ids.dedup();
    Ok(ids)
}
