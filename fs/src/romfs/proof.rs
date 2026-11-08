//! Optional full-image digest and the `.romfs-verified-v1` proof file.

use std::fs::File;
use std::path::Path;

use crate::disk::{self, DiskId};
use crate::sha256;

use super::error::LoadError;
use super::options::VerifyMode;

const PROOF_LEN: usize = 128;

pub(crate) fn verify(
    image: &File,
    image_len: u64,
    expect: [u8; 32],
    mode: VerifyMode,
    proof_dir: Option<&Path>,
) -> Result<(), LoadError> {
    if mode == VerifyMode::Off {
        return Ok(());
    }
    let id = disk::identity(image).map_err(|_| LoadError::ImageMissing)?;
    if id.size != image_len {
        return Err(LoadError::ImageSize);
    }
    if mode == VerifyMode::Full {
        if proof_dir.is_some_and(|dir| proof_matches(dir, &expect, &id)) {
            return Ok(());
        }
    }
    let got = disk::hash_file(image, 0, id.size).map_err(|_| LoadError::ImageDigest)?;
    if got != expect {
        return Err(LoadError::ImageDigest);
    }
    let after = disk::identity(image).map_err(|_| LoadError::ImageChanged)?;
    if after != id {
        return Err(LoadError::ImageChanged);
    }
    if let Some(dir) = proof_dir {
        let _ = disk::write_atomic(&dir.join(".romfs-verified-v1"), &encode(&expect, &id));
    }
    Ok(())
}

fn proof_matches(dir: &Path, digest: &[u8; 32], id: &DiskId) -> bool {
    let Ok(bytes) = std::fs::read(dir.join(".romfs-verified-v1")) else {
        return false;
    };
    bytes.as_slice() == encode(digest, id).as_slice()
}

fn encode(digest: &[u8; 32], id: &DiskId) -> [u8; PROOF_LEN] {
    let mut out = [0u8; PROOF_LEN];
    out[..16].copy_from_slice(b"TOTKRFS-PROOF-1");
    let hex = sha256::hex(digest);
    out[16..80].copy_from_slice(hex.as_bytes());
    out[88..92].copy_from_slice(&id.volume.to_le_bytes());
    out[96..104].copy_from_slice(&id.file_id.to_le_bytes());
    out[104..112].copy_from_slice(&id.size.to_le_bytes());
    out[112..120].copy_from_slice(&id.write_time.to_le_bytes());
    out[120..128].copy_from_slice(&id.create_time.to_le_bytes());
    out
}
