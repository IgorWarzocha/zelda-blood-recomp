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

pub(super) fn read(cpu: &mut cpu::Cpu, addr: u64, size: usize) -> Result<Vec<u8>> {
    if size > 256 * 1024 * 1024 {
        return Err(fault(memory::Error::Host {
            what: "filesystem write staging exceeds 256 MiB limit",
            addr,
            size: size as u64,
        }));
    }
    crate::graphics::admit_cpu_ranges(cpu, &[(addr, size as u64)])?;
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

pub(super) fn write(cpu: &mut cpu::Cpu, addr: u64, bytes: &[u8]) -> Result<()> {
    // Admit only this actual store, after the filesystem owner has been dropped.
    // Validation-only capacities must not publish bytes that a short read omits.
    crate::graphics::admit_cpu_write_ranges(cpu, &[(addr, bytes.len() as u64)])?;
    active::with_space(|space| space.write(GuestAddr::new(addr), bytes)).map_err(fault)
}

pub(super) fn string(cpu: &mut cpu::Cpu, addr: u64) -> Result<String> {
    // Guest filesystem paths are read repeatedly during scene loading. Fetch
    // readable runs instead of allocating and locking the address space for
    // each byte. Never probe across a guest page or the path-length boundary.
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 256];
    let mut offset = 0usize;
    while offset < fs::host::PATH_CAP {
        let at = addr
            .checked_add(offset as u64)
            .ok_or(Error::Guest(fs::FsResult::INVALID_PATH))?;
        let page_left = (memory::PAGE_SIZE - (at & (memory::PAGE_SIZE - 1))) as usize;
        let want = chunk.len().min(page_left).min(fs::host::PATH_CAP - offset);
        let bulk = active::with_space(|space| {
            if !space.readable(GuestAddr::new(at), want as u64)
                || space
                    .cpu_guard()
                    .is_some_and(|guard| guard.overlaps(at, want as u64))
            {
                return Ok(false);
            }
            space.read(GuestAddr::new(at), &mut chunk[..want])?;
            Ok(true)
        })
        .map_err(fault)?;
        if bulk {
            if let Some(end) = chunk[..want].iter().position(|&byte| byte == 0) {
                bytes.extend_from_slice(&chunk[..end]);
                return String::from_utf8(bytes)
                    .map_err(|_| Error::Guest(fs::FsResult::INVALID_PATH));
            }
            bytes.extend_from_slice(&chunk[..want]);
        } else {
            // The readable prefix may still end in NUL before a protection
            // boundary. A guarded chunk uses the same reached-byte path: never
            // publish an unseen suffix beyond NUL. Retain first-fault precedence.
            for index in 0..want {
                let current = at
                    .checked_add(index as u64)
                    .ok_or(Error::Guest(fs::FsResult::INVALID_PATH))?;
                let byte = read(cpu, current, 1)?[0];
                if byte == 0 {
                    return String::from_utf8(bytes)
                        .map_err(|_| Error::Guest(fs::FsResult::INVALID_PATH));
                }
                bytes.push(byte);
            }
        }
        offset += want;
    }
    Err(Error::Guest(fs::FsResult::INVALID_PATH))
}

pub(super) fn uid(cpu: &mut cpu::Cpu, addr: u64) -> Result<fs::AccountUid> {
    let bytes = read(cpu, addr, 16)?;
    Ok(fs::AccountUid {
        low: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
        high: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
    })
}

pub(super) fn size(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| Error::Guest(fs::FsResult::INVALID_ARGUMENT))
}
