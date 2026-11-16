//! Operation-local structural witnesses, never CPU/GPU content authority.
use super::*;
use crate::native::virtual_pool::{Pools, Span};
use std::collections::BTreeMap;

const LIMIT: usize = 256;
const PART_LIMIT: usize = 4096;
type Logical = (u64, u64);

struct Witness {
    size: u64,
    logical: Logical,
    spans: Vec<Span>,
}

#[derive(Default)]
pub(in crate::native::replay::native_shader) struct Mappings {
    generation: Option<u64>,
    originals: BTreeMap<u64, Witness>,
    parts: usize,
}

impl Mappings {
    pub(in crate::native::replay::native_shader) fn resolve(
        &mut self,
        catalog: &Pools,
        range: Range,
    ) -> Result<(Logical, Vec<Span>), Error> {
        let generation = catalog.mapping_generation();
        if self.generation != Some(generation) {
            self.originals.clear();
            self.parts = 0;
            self.generation = Some(generation);
        }
        let end = range
            .address
            .checked_add(range.size)
            .ok_or(Error::Argument)?;
        // Reuse only a single ORIGINAL complete candidate witness. Combining
        // distinct candidates could hide a logical allocation boundary/ambiguity.
        for (&start, witness) in self.originals.range(..=range.address).rev() {
            if end - start > witness.size {
                continue;
            }
            // A nested/overlapping logical pool may begin inside the original
            // interval even without a catalogue mutation. The original start's
            // unambiguous lookup does not prove a different start unambiguous.
            if start != range.address {
                let (_, current) = catalog.find(range.address)?;
                if (current.serial, current.generation) != witness.logical {
                    continue;
                }
            }
            let mut position = start;
            let mut clipped = Vec::new();
            for span in &witness.spans {
                let span_end = position.checked_add(span.size).ok_or(Error::Argument)?;
                let lo = position.max(range.address);
                let hi = span_end.min(end);
                if lo < hi {
                    let delta = lo - position;
                    clipped.push(Span {
                        offset: span.offset.checked_add(delta).ok_or(Error::Argument)?,
                        size: hi - lo,
                        cpu_address: span
                            .cpu_address
                            .map(|base| base.checked_add(delta).ok_or(Error::Argument))
                            .transpose()?,
                        ..*span
                    });
                }
                position = span_end;
                if position >= end {
                    break;
                }
            }
            record(true);
            return Ok((witness.logical, clipped));
        }
        let (logical, spans) = catalog.spans_with_pool(range.address, range.size)?;
        let logical = (logical.serial, logical.generation);
        // A full ledger simply stops retaining new witnesses; ordinary mapping
        // remains available, with no widened or fabricated result.
        let previous = self.originals.get(&range.address);
        let old_parts = previous.map_or(0, |witness| witness.spans.len());
        let parts = self.parts - old_parts + spans.len();
        if previous.is_none_or(|witness| witness.size < range.size)
            && (self.originals.len() < LIMIT || previous.is_some())
            && parts <= PART_LIMIT
        {
            self.parts = parts;
            self.originals.insert(
                range.address,
                Witness {
                    size: range.size,
                    logical,
                    spans: spans.clone(),
                },
            );
        }
        record(false);
        Ok((logical, spans))
    }
}

fn record(reused: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static RESOLVED: AtomicU64 = AtomicU64::new(0);
    static REUSED: AtomicU64 = AtomicU64::new(0);
    let counter = if reused { &REUSED } else { &RESOLVED };
    let count = counter.fetch_add(1, Relaxed) + 1;
    // Bounded activation receipts; neither count measures transfers or CPU time.
    if count == 1 || (count.is_power_of_two() && (4096..=65536).contains(&count)) {
        eprintln!(
            "nvn: operation mapping witnesses resolved={} reused={}; original full extents and capture failures retained, live storage admission unchanged",
            RESOLVED.load(Relaxed),
            REUSED.load(Relaxed)
        );
    }
}
