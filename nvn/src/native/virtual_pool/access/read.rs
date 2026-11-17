//! Construct a fully owned canonical read without clearing overwritten bytes.
use super::super::physical::Physical;
use super::{Error, Span, missing};
use std::{collections::BTreeMap, sync::MutexGuard};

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
    if can_batch(spans, size) {
        // Only immutable geometry was qualified. The current map owner still
        // checks each source, and a failed batch identifies its original span.
        memory
            .canonical_read_append_parts(
                spans.iter().map(|span| {
                    (
                        ::memory::GuestAddr::new(span.cpu_address.unwrap()),
                        span.size as usize,
                    )
                }),
                &mut out,
            )
            .map_err(|failure| match failure {
                ::memory::Error::Unreadable { addr, size } => missing(addr, size),
                _ => missing(address, size as u64),
            })?;
    } else {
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
    }
    if out.len() != size {
        return Err(Error::Argument);
    }
    Ok(out)
}

fn can_batch(spans: &[Span], size: usize) -> bool {
    if spans.len() < 2 {
        return false;
    }
    // Do not emit a geometry error before an earlier ordinary copy can fail.
    // Mixed backing or malformed geometry retains the complete original loop.
    spans
        .iter()
        .try_fold((0usize, 0usize), |(total, nonempty), span| {
            span.cpu_address?;
            let length = usize::try_from(span.size).ok()?;
            let total = total.checked_add(length).filter(|&total| total <= size)?;
            Some((total, nonempty + usize::from(length != 0)))
        })
        .is_some_and(|(total, nonempty)| total == size && nonempty > 1)
}
