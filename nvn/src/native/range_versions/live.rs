//! Exact answers for repeated queries at a live owner, never in snapshots.
use super::{Error, Versions};

const SLOTS: usize = 64;

#[derive(Clone, Copy, Default)]
struct Entry {
    start: u64,
    end: u64,
    version: u64,
}

#[derive(Default)]
pub(in crate::native) struct LiveVersions {
    versions: Versions,
    valid: u64,
    entries: Option<Box<[Entry; SLOTS]>>,
}

impl LiveVersions {
    pub(in crate::native) fn versions(&self) -> &Versions {
        &self.versions
    }

    /// Invalidate before lending the unique mutation path. The memo neither
    /// retains the old root nor changes any original witness held by readers.
    pub(in crate::native) fn edit(&mut self) -> &mut Versions {
        self.valid = 0;
        &mut self.versions
    }

    pub(in crate::native) fn version(&mut self, start: u64, size: u64) -> Result<u64, Error> {
        let end = start.checked_add(size).ok_or(Error::Argument)?;
        if start == end {
            return Ok(0);
        }
        let key = start.wrapping_mul(0x9e3779b97f4a7c15) ^ end.wrapping_mul(0xbf58476d1ce4e5b9);
        let slot = (key >> (u64::BITS - SLOTS.ilog2())) as usize;
        let bit = 1 << slot;
        let entries = self
            .entries
            .get_or_insert_with(|| Box::new([Entry::default(); SLOTS]));
        let entry = &mut entries[slot];
        let hit = self.valid & bit != 0 && (entry.start, entry.end) == (start, end);
        if !hit {
            let version = self.versions.version(start, size)?;
            *entry = Entry {
                start,
                end,
                version,
            };
            self.valid |= bit;
        }
        report(hit);
        Ok(entry.version)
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
