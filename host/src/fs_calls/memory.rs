use super::{Error, Result};
use crate::{active, fault::BootFault};
use memory::GuestAddr;

fn fault(detail: memory::Error) -> Error {
    Error::Fault(BootFault::Memory { detail })
}

pub(super) fn writable(addr: u64, size: u64) -> Result<()> {
    active::with_space(|space| {
        if space.writable(GuestAddr::new(addr), size) {
            Ok(())
        } else {
            Err(memory::Error::NotWritable { addr, size })
        }
    })
    .map_err(fault)
}

pub(super) fn read(addr: u64, size: usize) -> Result<Vec<u8>> {
    if size > 256 * 1024 * 1024 {
        return Err(fault(memory::Error::Host {
            what: "filesystem write staging exceeds 256 MiB limit",
            addr,
            size: size as u64,
        }));
    }
    active::with_space(|space| {
        if !space.readable(GuestAddr::new(addr), size as u64) {
            return Err(memory::Error::Unreadable {
                addr,
                size: size as u64,
            });
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| memory::Error::Host {
                what: "filesystem buffer allocation",
                addr,
                size: size as u64,
            })?;
        bytes.resize(size, 0);
        space.read(GuestAddr::new(addr), &mut bytes)?;
        Ok(bytes)
    })
    .map_err(fault)
}

pub(super) fn write(addr: u64, bytes: &[u8]) -> Result<()> {
    active::with_space(|space| space.write(GuestAddr::new(addr), bytes)).map_err(fault)
}

pub(super) fn string(addr: u64) -> Result<String> {
    let mut bytes = Vec::new();
    for offset in 0..fs::host::PATH_CAP {
        let at = addr
            .checked_add(offset as u64)
            .ok_or(Error::Guest(fs::FsResult::INVALID_PATH))?;
        let byte = read(at, 1)?[0];
        if byte == 0 {
            return String::from_utf8(bytes).map_err(|_| Error::Guest(fs::FsResult::INVALID_PATH));
        }
        bytes.push(byte);
    }
    Err(Error::Guest(fs::FsResult::INVALID_PATH))
}

pub(super) fn uid(addr: u64) -> Result<fs::AccountUid> {
    let bytes = read(addr, 16)?;
    Ok(fs::AccountUid {
        low: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        high: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
    })
}

pub(super) fn size(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::Guest(fs::FsResult::INVALID_ARGUMENT))
}
