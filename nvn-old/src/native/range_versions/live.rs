//! Exact answers for repeated queries at a live owner, never in snapshots.
use super::{Error, Versions};

const SLOTS: usize = 64;

#[derive(Default)]
struct Entry {
    start: u64,
    end: u64,
    version: u64,
    receipt: Option<super::receipt::Owner>,
}

#[derive(Default)]
pub(in crate::native) struct LiveVersions {
    versions: Versions,
    subscribers: crate::native::source_receipt::Subscribers,
    valid: u64,
    entries: Option<Box<[Entry; SLOTS]>>,
}

impl LiveVersions {
    pub(in crate::native) fn versions(&self) -> &Versions {
        &self.versions
    }

    pub(in crate::native) fn write(
        &mut self,
        start: u64,
        size: u64,
        version: u64,
    ) -> Result<(), Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        if start < end {
            self.subscribers.invalidate(start, size);
            self.invalidate(|entry| entry.start < end && start < entry.end);
        }
        self.versions.write(start, size, version)
    }

    pub(in crate::native) fn write_sorted(
        &mut self,
        updates: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        for &(start, end, _) in updates {
            self.subscribers
                .invalidate(start, end.saturating_sub(start));
        }
        match updates {
            [] => return Ok(()),
            [(start, end, _)] => {
                self.invalidate(|entry| entry.start < *end && *start < entry.end);
            }
            [first, .., last] => self.invalidate(|entry| {
                if entry.end <= first.0 || last.1 <= entry.start {
                    return false;
                }
                let n = updates.partition_point(|&(_, end, _)| end <= entry.start);
                updates
                    .get(n)
                    .is_some_and(|&(start, _, _)| start < entry.end)
            }),
        }
        self.versions.write_sorted(updates)
    }

    fn invalidate(&mut self, overlaps: impl Fn(&Entry) -> bool) {
        // A disjoint write can change the tree root without changing a cached
        // selection. Revoke touching receipts before mutating, including
        // same-value writes. No history or source payload is retained here.
        let mut pending = self.valid;
        if let Some(entries) = &mut self.entries {
            while pending != 0 {
                let slot = pending.trailing_zeros() as usize;
                let bit = 1 << slot;
                pending ^= bit;
                if overlaps(&entries[slot]) {
                    entries[slot].receipt = None;
                    self.valid &= !bit;
                }
            }
        }
    }

    pub(in crate::native) fn subscribe(
        &mut self,
        start: u64,
        size: u64,
        version: u64,
        receipt: &crate::native::source_receipt::Receipt,
    ) -> Result<bool, Error> {
        if self.version(start, size)? != version {
            return Ok(false);
        }
        self.subscribers.subscribe(start, size, receipt);
        Ok(true)
    }

    pub(in crate::native) fn version(&mut self, start: u64, size: u64) -> Result<u64, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        if start == end {
            return Ok(0);
        }
        Ok(self.entry(start, end)?.version)
    }

    pub(in crate::native) fn receipt(
        &mut self,
        start: u64,
        size: u64,
    ) -> Result<(u64, super::Receipt), Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        let entry = self.entry(start, end)?;
        let receipt = entry.receipt.get_or_insert_with(Default::default).receipt();
        Ok((entry.version, receipt))
    }

    fn entry(&mut self, start: u64, end: u64) -> Result<&mut Entry, Error> {
        let key = start.wrapping_mul(0x9e3779b97f4a7c15) ^ end.wrapping_mul(0xbf58476d1ce4e5b9);
        let slot = (key >> (u64::BITS - SLOTS.ilog2())) as usize;
        let bit = 1 << slot;
        let entries = self
            .entries
            .get_or_insert_with(|| Box::new(std::array::from_fn(|_| Entry::default())));
        let entry = &mut entries[slot];
        let hit = self.valid & bit != 0 && (entry.start, entry.end) == (start, end);
        if !hit {
            // Replacing a memo slot revokes its old receipt even if its source
            // did not change. A miss must recheck the original exact witness.
            entry.receipt = None;
            let version = self.versions.version(start, end - start)?;
            *entry = Entry {
                start,
                end,
                version,
                receipt: None,
            };
            self.valid |= bit;
        }
        report(hit);
        Ok(entry)
    }
}

fn report(hit: bool) {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static ENABLED: OnceLock<bool> = OnceLock::new();
    static QUERIES: AtomicU64 = AtomicU64::new(0);
    static HITS: AtomicU64 = AtomicU64::new(0);
    if !*ENABLED
        .get_or_init(|| std::env::var("ZELDA_NATIVE_ADMISSION_DIAGNOSTICS").as_deref() == Ok("1"))
    {
        return;
    }
    if hit {
        HITS.fetch_add(1, Relaxed);
    }
    let queries = QUERIES.fetch_add(1, Relaxed) + 1;
    if queries.is_power_of_two() {
        eprintln!(
            "nvn: live range version queries={queries} exact_hits={}",
            HITS.load(Relaxed)
        );
    }
}
