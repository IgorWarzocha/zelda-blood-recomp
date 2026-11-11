//! Full captured Answers recipes, independent of a translator's use-mask ID.
//! Two requests that share today's InputId can diverge after compiler changes.

use std::fs;
use std::io::Read;

use super::error::ServiceError;
use super::input::{StoredInput, decode_input, encode_input};
use super::state::State;
use crate::request::Prepared;
use crate::types::Answers;

const MAGIC: &[u8; 8] = b"TKVAR001";

pub(crate) fn remember(
    state: &mut State,
    control: &[u8],
    code: &[u8],
    c1: &[u8],
    answers: &Answers,
    prepared: &Prepared,
) -> Result<[u8; 32], ServiceError> {
    let mut identity = prepared.code_hash.to_vec();
    identity.extend_from_slice(&crate::identity::pack_geometry_answers(answers));
    let variant = crate::sha256::sha256(&identity);
    if state.stored_variants.contains(&variant) {
        return Ok(variant);
    }
    if state.cache_dir.as_os_str().is_empty() {
        return Err(ServiceError::NoCache);
    }
    let payload = encode_input(control, code, c1, answers, prepared);
    if payload.len() as u64 > super::manifest::MAX_INPUT_BYTES {
        return Err(ServiceError::PreparationFailed(
            "captured variant exceeds input ingestion contract".into(),
        ));
    }
    let mut data = MAGIC.to_vec();
    data.extend_from_slice(&variant);
    data.extend_from_slice(&payload);
    let checksum = crate::sha256::sha256(&data);
    data.extend_from_slice(&checksum);
    let directory = state.cache_dir.join("variants");
    fs::create_dir_all(&directory)
        .map_err(|e| ServiceError::PreparationFailed(format!("create captured variants: {e}")))?;
    let path = directory.join(format!("{}.variant", crate::identity::hex_encode(&variant)));
    if !path.exists() {
        if !super::pair::write_atomic(&path, &data) {
            return Err(ServiceError::PreparationFailed(format!(
                "persist full captured variant {}",
                path.display()
            )));
        }
    } else if fs::read(&path).map_err(|e| ServiceError::PreparationFailed(e.to_string()))? != data {
        return Err(ServiceError::PreparationFailed(format!(
            "captured full-answer variant conflict {}",
            path.display()
        )));
    }
    state.stored_variants.insert(variant);
    Ok(variant)
}

pub(crate) fn known(dir: &std::path::Path) -> Result<Vec<[u8; 32]>, ServiceError> {
    let entries = match fs::read_dir(dir.join("variants")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(ServiceError::PreparationFailed(format!(
                "captured variant manifest: {e}"
            )));
        }
    };
    let mut result = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| ServiceError::PreparationFailed(e.to_string()))?;
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".variant")) else {
            continue;
        };
        result.push(crate::identity::parse_hex32(stem).ok_or_else(|| {
            ServiceError::PreparationFailed("malformed full-answer variant name".into())
        })?);
    }
    result.sort();
    result.dedup();
    Ok(result)
}

pub(crate) fn read(dir: &std::path::Path, variant: &[u8; 32]) -> Result<StoredInput, ServiceError> {
    let path = dir
        .join("variants")
        .join(format!("{}.variant", crate::identity::hex_encode(variant)));
    let fail = |why| {
        ServiceError::PreparationFailed(format!("captured variant {}: {why}", path.display()))
    };
    let file = fs::File::open(&path).map_err(|e| fail(e.to_string()))?;
    let max = super::manifest::MAX_INPUT_BYTES + 72;
    if file.metadata().map_err(|e| fail(e.to_string()))?.len() > max {
        return Err(fail("size".into()));
    }
    let mut data = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut data)
        .map_err(|e| fail(e.to_string()))?;
    if data.len() < 72 || data.len() as u64 > max || &data[..8] != MAGIC || data[8..40] != *variant
    {
        return Err(fail("header".into()));
    }
    let end = data.len() - 32;
    if crate::sha256::sha256(&data[..end]) != data[end..] {
        return Err(fail("checksum".into()));
    }
    decode_input(&data[40..end]).ok_or_else(|| fail("source/answers".into()))
}
