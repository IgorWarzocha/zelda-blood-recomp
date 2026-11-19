//! Weak copy receipts survive compaction without retaining captured payloads.
use super::*;
use crate::native::asynchronous::CapturedInputPart;
use std::sync::Weak;

const LIMIT: usize = 2048;

struct Receipt {
    range: Range<usize>,
    source: Weak<Vec<u8>>,
    offset: usize,
    copy_version: u64,
    write_generation: u64,
    comparison_reclaims: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: BTreeMap<usize, Receipt>,
}

impl Cache {
    fn insert(&mut self, receipt: Receipt) {
        // These are optional proofs. Dropping a whole overlapping receipt is
        // conservative and avoids building a second seed/publication ledger.
        let previous = self
            .entries
            .range(..receipt.range.start)
            .next_back()
            .filter(|(_, old)| old.range.end > receipt.range.start)
            .map(|(&start, _)| start);
        if let Some(start) = previous {
            self.entries.remove(&start);
        }
        self.entries
            .extract_if(receipt.range.clone(), |_, _| true)
            .for_each(drop);
        if self.entries.len() >= LIMIT {
            self.entries.retain(|_, old| old.source.strong_count() != 0);
            if self.entries.len() >= LIMIT {
                self.entries.clear();
            }
        }
        self.entries.insert(receipt.range.start, receipt);
    }
}

impl State {
    // Called only after ordinary compaction applied these unclaimed seeds to
    // G. No pending writer/publication overlaps them. Keep the ORIGINAL body
    // copy version: the prologue increments input_generation before compaction
    // and records its own uploads later, so its new clock cannot be a receipt.
    pub(super) fn retain_compacted_inputs(&mut self, seeds: &[Seed]) -> Result<(), Error> {
        let mut retained = 0;
        for seed in seeds {
            if !matches!(seed.authority, SeedAuthority::QueuedCopy)
                || self.copies.version(&seed.range)? != seed.copy_version
                || self
                    .write_versions
                    .version(seed.range.start as u64, seed.range.len() as u64)?
                    > seed.write_generation
                || !self.page_index.complete.covers(&seed.range)
            {
                continue;
            }
            let end = seed
                .offset
                .checked_add(seed.range.len())
                .ok_or(Error::Argument)?;
            seed.bytes
                .visit(seed.offset..end, |relative, source, offset, size| {
                    let start = seed
                        .range
                        .start
                        .checked_add(relative)
                        .ok_or(Error::Argument)?;
                    self.compacted_inputs.insert(Receipt {
                        range: start..start.checked_add(size).ok_or(Error::Argument)?,
                        source: Arc::downgrade(source),
                        offset,
                        copy_version: seed.copy_version,
                        write_generation: seed.write_generation,
                        comparison_reclaims: self.comparison_reclaims,
                    });
                    retained += 1;
                    Ok(())
                })?;
        }
        report_retained(retained, self.compacted_inputs.entries.len());
        Ok(())
    }

    pub(super) fn reuse_compacted_input(
        &self,
        range: &Range<usize>,
        part: &CapturedInputPart,
    ) -> Result<bool, Error> {
        let Some((_, original)) = self
            .compacted_inputs
            .entries
            .range(..=range.start)
            .next_back()
            .filter(|(_, original)| original.range.end >= range.end)
        else {
            return Ok(false);
        };
        if !Weak::ptr_eq(&original.source, &Arc::downgrade(&part.bytes))
            || original.offset.checked_add(range.start - original.range.start) != Some(part.offset)
            || original.comparison_reclaims != self.comparison_reclaims
            || !self.page_index.complete.covers(range)
            // Compare the complete original copy extent, not a subrange's
            // maximum. Every later copy gets a strictly newer owner clock.
            || self.copies.version(&original.range)? != original.copy_version
            || self.write_versions.version(range.start as u64, range.len() as u64)?
                > original.write_generation
        {
            return Ok(false);
        }
        // The caller installs this consumer's exact prologue protection under
        // this same Shadow lock. No copy, writer or CPU visibility is invented.
        Ok(true)
    }
}

fn report_retained(count: u64, entries: usize) {
    if count == 0 {
        return;
    }
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static RECEIPTS: AtomicU64 = AtomicU64::new(0);
    RECEIPTS.fetch_add(count, Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: compacted input copy receipts batches={calls} retained={} owner_entries={entries} owner_limit={LIMIT}; weak source identities, original copy/write lineage and comparison reclamation generation, no payload retention",
            RECEIPTS.load(Relaxed),
        );
    }
}
