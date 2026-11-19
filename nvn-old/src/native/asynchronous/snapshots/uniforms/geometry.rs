//! Queue-capture geometry from one catalogue loan, without content authority.
use super::{Declarations, Error, Packet, storage};
use crate::native::DeviceSession;
use crate::native::{
    replay::Range,
    virtual_pool::{RangeCursor, Span},
};

pub(super) struct Capture {
    pub(super) spans: Result<Vec<Span>, Error>,
    pub(super) kinds: u8,
}

pub(super) const UNIFORM: u8 = 1;
const STORAGE: u8 = 2;
const FIXED: u8 = 4;
const ROOT: u8 = 8;

pub(super) fn prepare(
    runtime: &DeviceSession,
    packet: &mut Packet,
    ranges: Vec<crate::native::constant_window::Capture>,
    storage_ranges: Vec<Range>,
    fixed_ranges: Vec<Range>,
    root_ranges: Vec<Range>,
) -> Result<(Vec<Capture>, Declarations), Error> {
    let mut storage: Vec<_> = storage_ranges
        .into_iter()
        .map(|range| (range, STORAGE))
        .chain(root_ranges.into_iter().map(|range| (range, ROOT)))
        .collect();
    // Keep the ordinary storage fault order, including exact duplicates
    // with multiple purposes, while exposing the provenance in the receipt.
    storage.sort_unstable_by_key(|(range, _)| (range.address, range.size));
    storage.dedup_by(|(range, kind), (previous, kinds)| {
        if (range.address, range.size) == (previous.address, previous.size) {
            *kinds |= *kind;
            true
        } else {
            false
        }
    });
    let mut inputs = ranges
        .into_iter()
        .map(|capture| (capture.range, UNIFORM, capture.bytes))
        .chain(
            storage
                .into_iter()
                .map(|(range, kind)| (range, kind, range.size)),
        )
        .chain(
            fixed_ranges
                .into_iter()
                .map(|range| (range, FIXED, range.size)),
        )
        .filter(|(range, kind, _)| range.address != 0 && (*kind == FIXED || range.size != 0))
        .peekable();
    // Empty capture previously made no catalogue request, including poison.
    if inputs.peek().is_none() {
        return Ok((Vec::new(), Declarations::default()));
    }
    let catalog = runtime.pool_catalog()?;
    let mut cursor = RangeCursor::new(&catalog);
    let mut declarations = Declarations::new(catalog.mapping_generation());
    let mut intervals = Vec::new();
    for (mut range, kind, capture_bytes) in inputs {
        let uniform = kind == UNIFORM;
        let fixed = kind == FIXED;
        let original = range;
        // A zero-length logical range retains exactly the pool-start lookup.
        // It performs no physical walk and grants no byte or page authority.
        let pool = match cursor.resolve(range.address, 0).map(|range| range.info()) {
            Ok(pool) => pool,
            Err(error) if !uniform && storage::missing_memory(&error) => {
                packet.storage_unavailable(original, error);
                continue;
            }
            Err(error) if fixed && storage::unavailable_fixed_input(&error) => {
                packet.storage_unavailable(original, error);
                continue;
            }
            Err(error) => return Err(error),
        };
        // Structural only, including device ranges that do not get CPU
        // snapshots. Unsupported/speculative misses report nothing here.
        let declared = declarations.record(original, || {
            catalog
                .probe_range(original.address, original.size)
                .ok()
                .flatten()?
                .single_span()
        });
        if pool.flags & 0x309 != 0 || pool.cpu_base.is_none() {
            continue;
        }
        if fixed && range.size == 0 {
            let contiguous = catalog.contiguous(range.address).map_err(|error| {
                error.context(format!(
                    "resolve unsized GPU buffer at {:#x}",
                    range.address
                ))
            });
            match contiguous {
                Ok(span) => range.size = span.size,
                Err(error) if storage::unavailable_fixed_input(&error) => {
                    packet.storage_unavailable(original, error);
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        if !uniform && declared.is_none() {
            if let Err(error) = spans(&mut cursor, range.address, range.size) {
                if storage::missing_memory(&error)
                    || (fixed && storage::unavailable_fixed_input(&error))
                {
                    packet.storage_unavailable(original, error);
                    continue;
                }
                return Err(error.context(format!(
                    "queued buffer capture candidate {:#x}+{:#x} pool={} generation={}",
                    range.address, range.size, pool.serial, pool.generation
                )));
            }
        }
        let length = if uniform {
            // Keep the original declaration and its mapping witness above.
            // Only bytes consumed by this binding version enter the snapshot.
            range.size.min(capture_bytes).min(65536)
        } else {
            range.size
        };
        let start = range.address & !255;
        let end = range
            .address
            .checked_add(length)
            .and_then(|n| n.checked_add(255))
            .ok_or(Error::Argument)?
            & !255;
        let start = start.max(pool.base);
        let end = end.min(pool.base.checked_add(pool.size).ok_or(Error::Argument)?);
        intervals.push((pool.serial, pool.generation, start, end, kind));
    }
    // Preserve the exact identity and ordering of the original interval union.
    intervals.sort_unstable();
    let mut merged: Vec<(u64, u64, u64, u64, u8)> = Vec::new();
    for (serial, generation, start, end, kinds) in intervals {
        if let Some(last) = merged.last_mut() {
            if last.0 == serial && last.1 == generation && start <= last.3 {
                last.3 = last.3.max(end);
                last.4 |= kinds;
                continue;
            }
        }
        merged.push((serial, generation, start, end, kinds));
    }
    // Keep mapping errors at their original capture position. A later mapping
    // failure cannot overtake an earlier source/canonical failure. All range
    // loans end here; only owned descriptors escape for fresh content checks.
    let captures = merged
        .into_iter()
        .map(|(serial, generation, start, end, kinds)| Capture {
            spans: spans(&mut cursor, start, end - start).map_err(|error| {
                error.context(format!(
                    "merged queued capture pool={serial} generation={generation} range={start:#x}+{:#x}",
                    end - start
                ))
            }),
            kinds,
        })
        .collect();
    Ok((captures, declarations))
}

fn spans(cursor: &mut RangeCursor<'_>, address: u64, size: u64) -> Result<Vec<Span>, Error> {
    cursor
        .resolve(address, size)
        .and_then(|range| range.spans())
        .map_err(|error| error.context(format!("resolve GPU range {address:#x}+{size:#x}")))
}
