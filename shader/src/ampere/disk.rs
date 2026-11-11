//! Reusable source-only lowering, independent of live descriptor answers.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::Program;
use crate::sha256::sha256;

const MAGIC: &[u8; 8] = b"TKAPC001";
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn directory(root: &Path) -> PathBuf {
    root.join(env!("ZELDA_AMPERE_ID"))
}

pub(super) fn key(control: &[u8], code: &[u8], task: Option<(&[u8], u64)>) -> [u8; 32] {
    let mut data =
        Vec::with_capacity(control.len() + code.len() + task.map_or(0, |(c, _)| c.len()) + 32);
    for bytes in [control, code, task.map_or(&[][..], |(c, _)| c)] {
        data.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        data.extend_from_slice(bytes);
    }
    data.extend_from_slice(&task.map_or(0, |(_, id)| id).to_le_bytes());
    sha256(&data)
}

fn path(dir: &Path, key: &[u8; 32]) -> PathBuf {
    dir.join(format!("{}.native", crate::identity::hex_encode(key)))
}

pub(super) fn read(dir: &Path, key: &[u8; 32]) -> Option<Program> {
    let file = fs::File::open(path(dir, key)).ok()?;
    if file.metadata().ok()?.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() < 80
        || bytes.len() as u64 > MAX_BYTES
        || bytes.get(..8)? != MAGIC
        || bytes.get(8..40)? != key
    {
        return None;
    }
    let checksum = bytes.len() - 32;
    if sha256(&bytes[..checksum]) != bytes[checksum..] {
        return None;
    }
    let control_len = u32::from_le_bytes(bytes[40..44].try_into().ok()?) as usize;
    let code_len = u32::from_le_bytes(bytes[44..48].try_into().ok()?) as usize;
    if control_len != crate::CONTROL_BYTES || 48 + control_len + code_len != checksum {
        return None;
    }
    let control = bytes[48..48 + control_len].to_vec();
    if super::word(&control, 0x704) as usize != code_len {
        return None;
    }
    Some(Program {
        control,
        code: bytes[48 + control_len..checksum].to_vec(),
    })
}

pub(super) fn write(dir: &Path, key: &[u8; 32], program: &Program) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let mut bytes = Vec::with_capacity(80 + program.control.len() + program.code.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(key);
    bytes.extend_from_slice(&(program.control.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&(program.code.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&program.control);
    bytes.extend_from_slice(&program.code);
    let checksum = sha256(&bytes);
    bytes.extend_from_slice(&checksum);
    let path = path(dir, key);
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, bytes)
        .and_then(|_| fs::rename(&tmp, path))
        .is_ok()
}
