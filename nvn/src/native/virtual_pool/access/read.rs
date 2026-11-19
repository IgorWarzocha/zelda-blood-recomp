//! Construct a fully owned canonical read without clearing overwritten bytes.
use super::super::physical::Physical;
use super::{Error, Span, missing};
use crate::native::DeviceSession;
use std::{collections::BTreeMap, sync::MutexGuard};

impl DeviceSession {
    /// Internal stack read only. The caller admits the actual producers and
    /// validates its original catalogue generation before consuming the value.
    pub(in crate::native) fn canonical_read_mapped_word(
        &self,
        span: Span,
        timestamp_only_value: bool,
    ) -> Result<u64, Error> {
        let base = span
            .cpu_address
            .filter(|_| span.size == 8)
            .ok_or(Error::Argument)?;
        let address = ::memory::GuestAddr::new(base);
        let space = self.shared.memory.lock().map_err(|_| missing(base, 8))?;
        if !space.readable(address, 8) {
            return Err(missing(base, 8));
        }
        if timestamp_only_value {
            return Ok(0);
        }
        let mut bytes = [0; 8];
        space
            .canonical_read(address, &mut bytes)
            .map_err(|_| missing(base, 8))?;
        Ok(u64::from_le_bytes(bytes))
    }
}

pub(super) fn whole(
    address: u64,
    size: usize,
    spans: &[Span],
    memory: &::memory::AddressSpace,
    physical: &BTreeMap<u64, MutexGuard<'_, Physical>>,
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| missing(address, size as u64))?;
    for span in spans {
        let length = usize::try_from(span.size).map_err(|_| Error::Argument)?;
        if length > size.checked_sub(out.len()).ok_or(Error::Argument)? {
            return Err(Error::Argument);
        }
        if let Some(base) = span.cpu_address {
            memory
                .canonical_read_append(::memory::GuestAddr::new(base), length, &mut out)
                .map_err(|_| missing(base, span.size))?;
        } else {
            let start = usize::try_from(span.offset).map_err(|_| Error::Argument)?;
            let end = start.checked_add(length).ok_or(Error::Argument)?;
            let bytes = physical
                .get(&span.serial)
                .and_then(|storage| storage.bytes.get(start..end))
                .ok_or(Error::Argument)?;
            out.extend_from_slice(bytes);
        }
    }
    if out.len() != size {
        return Err(Error::Argument);
    }
    Ok(out)
}
