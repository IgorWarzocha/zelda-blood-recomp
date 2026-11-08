//! Bytes a guest procedure reads from the guest address space.
//!
//! The implementation must not call back into a procedure. Submit preparation
//! holds the front end while it reads.

use super::error::Error;

/// Why a guest read failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoadError {
    pub addr: u64,
    pub len: usize,
}

/// Guest bytes for one procedure call.
pub trait GuestLoad: Send {
    fn load(&mut self, addr: u64, dst: &mut [u8]) -> Result<(), LoadError>;
}

pub(crate) fn read_u64s(
    load: &mut dyn GuestLoad,
    addr: u64,
    count: usize,
) -> Result<Vec<u64>, Error> {
    let Some(nbytes) = count.checked_mul(8) else {
        return Err(Error::BadArgument);
    };
    if nbytes == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = vec![0u8; nbytes];
    load.load(addr, &mut bytes)
        .map_err(|_| Error::Unreadable { addr, len: nbytes })?;
    let mut out = Vec::with_capacity(count);
    for chunk in bytes.chunks_exact(8) {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(chunk);
        out.push(u64::from_le_bytes(buf));
    }
    Ok(out)
}

pub(crate) fn read_cstr(load: &mut dyn GuestLoad, addr: u64) -> Result<String, Error> {
    let mut raw = Vec::new();
    loop {
        if raw.len() == 128 {
            return Err(Error::Name);
        }
        let at = addr.wrapping_add(raw.len() as u64);
        let mut byte = [0u8; 1];
        load.load(at, &mut byte)
            .map_err(|_| Error::Unreadable { addr: at, len: 1 })?;
        if byte[0] == 0 {
            break;
        }
        raw.push(byte[0]);
    }
    String::from_utf8(raw).map_err(|_| Error::Name)
}

pub(crate) fn read_exact(
    load: &mut dyn GuestLoad,
    addr: u64,
    len: usize,
) -> Result<Vec<u8>, Error> {
    let mut bytes = vec![0u8; len];
    load.load(addr, &mut bytes)
        .map_err(|_| Error::Unreadable { addr, len })?;
    Ok(bytes)
}
