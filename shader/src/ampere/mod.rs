//! Original NVN2 Ampere source boundaries and stable archive producer identities.

pub(crate) mod provenance;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    Control,
    Code,
}

pub fn is_native(control: &[u8]) -> bool {
    control.len() >= 8 && word(control, 0) == 0x9876_1234 && word(control, 4) == 0xc9
}

/// Exact normalized raw source identity used by static discovery and live loads.
pub fn source_digest(
    control: &[u8],
    code: &[u8],
    task: Option<(&[u8], u64)>,
) -> Result<[u8; 32], Error> {
    let (control, code) = source_parts(control, code)?;
    let task = if native_kind(control).is_some() {
        task
    } else {
        None
    };
    Ok(key(control, code, task))
}

/// Declared original extents, independent of archive padding or live allocation
/// capacity. Persistence and its identity check must use this same boundary.
pub(crate) fn source_parts<'a>(
    control: &'a [u8],
    code: &'a [u8],
) -> Result<(&'a [u8], &'a [u8]), Error> {
    if !is_native(control) || control.len() < 0x48 {
        return Err(Error::Control);
    }
    let control_len = match word(control, 0x30) {
        0 => 0xd8,
        n => n as usize,
    };
    let code_len = (word(control, 0x38) as usize).max(word(control, 0x44) as usize);
    if control_len < 0xb7 || control_len > control.len() || code_len < 16 || code_len > code.len() {
        return Err(Error::Code);
    }
    Ok((&control[..control_len], &code[..code_len]))
}

pub fn native_kind(control: &[u8]) -> Option<u32> {
    (is_native(control) && control.len() > 0x56 && word(control, 8) == 0x14)
        .then(|| u32::from(control[0x56]))
        .filter(|&kind| matches!(kind, 6 | 7))
}

pub fn identity(control: &[u8], code: &[u8]) -> Result<u64, Error> {
    if control.len() < 0x48 {
        return Err(Error::Control);
    }
    let size = match word(control, 0x30) {
        0 => 0xd8,
        size => size as usize,
    };
    let length = (word(control, 0x38) as usize).max(word(control, 0x44) as usize);
    if size > control.len() || length > code.len() {
        return Err(Error::Code);
    }
    Ok(control[..size]
        .iter()
        .chain(&code[..length])
        .fold(0xcbf29ce484222325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        }))
}

fn key(control: &[u8], code: &[u8], task: Option<(&[u8], u64)>) -> [u8; 32] {
    let mut data =
        Vec::with_capacity(control.len() + code.len() + task.map_or(0, |(c, _)| c.len()) + 32);
    for bytes in [control, code, task.map_or(&[][..], |(c, _)| c)] {
        data.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        data.extend_from_slice(bytes);
    }
    data.extend_from_slice(&task.map_or(0, |(_, id)| id).to_le_bytes());
    crate::sha256::sha256(&data)
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
