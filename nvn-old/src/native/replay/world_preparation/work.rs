//! Bind preparation receipts to the exact ordered source and typed work list.
use super::*;

pub(super) fn work_identity(
    _root: &Path,
    digests: &[[u8; 32]],
    recipes: &[native_shader::recipes::Recipe],
) -> Result<String, Error> {
    let mut bytes = b"NVN-PREPARATION-WORK-1".to_vec();
    bytes.extend_from_slice(&(digests.len() as u64).to_le_bytes());
    for digest in digests {
        bytes.extend_from_slice(digest);
    }
    bytes.extend_from_slice(&(recipes.len() as u64).to_le_bytes());
    for recipe in recipes {
        let payload = recipe.payload()?;
        bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&payload);
    }
    Ok(n::preparation_digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
