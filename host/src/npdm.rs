//! `main.npdm` check from `rt_boot`.
//!
//! The main thread is priority 44, core 0, and a 1 MiB stack. A different
//! META record is a different game build.

use std::path::Path;

use kernel::{CoreId, MAIN_STACK_BYTES, Priority};

use crate::error::Error;

/// Zelda application id (`RT_APPLICATION_ID`).
const APPLICATION_ID: u64 = 0x0400_4860_24de_c000;

/// Refuse a prepared ExeFS whose `main.npdm` is not this runtime's main thread.
pub fn check(dir: &Path) -> Result<(), Error> {
    let path = dir.join("main.npdm");
    let bytes = std::fs::read(&path).map_err(|err| Error::Read {
        name: "main.npdm",
        path,
        detail: err.to_string(),
    })?;
    let header = parse(&bytes)?;
    if header.program_id != APPLICATION_ID {
        return Err(Error::Npdm(format!(
            "main.npdm program id {:#x} differs from {:#x}",
            header.program_id, APPLICATION_ID
        )));
    }
    if header.priority != Priority::MAIN.raw()
        || header.core != CoreId::MAIN.index()
        || u64::from(header.stack) != MAIN_STACK_BYTES
    {
        return Err(Error::Npdm(format!(
            "main.npdm asks for priority {}, core {}, stack {:#x}",
            header.priority, header.core, header.stack
        )));
    }
    Ok(())
}

struct Meta {
    program_id: u64,
    priority: u8,
    core: u8,
    stack: u32,
}

fn parse(bytes: &[u8]) -> Result<Meta, Error> {
    if bytes.len() < 0x80 || &bytes[..4] != b"META" {
        return Err(Error::Npdm("main.npdm has no META header".to_string()));
    }
    let aci_offset = u32_at(bytes, 0x70) as usize;
    let aci_size = u32_at(bytes, 0x74) as usize;
    let aci_fits = aci_offset
        .checked_add(aci_size)
        .is_some_and(|end| end <= bytes.len());
    if aci_size < 0x18 || !aci_fits || &bytes[aci_offset..aci_offset + 4] != b"ACI0" {
        return Err(Error::Npdm(
            "main.npdm has no valid ACI0 program identity".to_string(),
        ));
    }
    Ok(Meta {
        program_id: u64_at(bytes, aci_offset + 0x10),
        priority: bytes[0x0e],
        core: bytes[0x0f],
        stack: u32_at(bytes, 0x1c),
    })
}

fn u32_at(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn u64_at(bytes: &[u8], off: usize) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[off..off + 8]);
    u64::from_le_bytes(buf)
}
