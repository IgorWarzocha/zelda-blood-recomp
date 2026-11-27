//! Choose source scopes from recurring real scans and stable seed coverage.
//! The memory owner admits and releases kernel watch pages. The GPU source
//! ledger alone can lend the original seed that reached native submission.
use super::*;
use memory::CpuSourceLease;
use std::sync::LazyLock;

const MIN_BYTES: u64 = 2 << 20;
const MAX_BYTES: u64 = 256 << 20;
const MAX_CANDIDATES: usize = 96;
const IDLE_OBSERVATIONS: u64 = 16_384;
const MIN_CLEAN_USES: u32 = 16;

static ENABLED: LazyLock<bool> = LazyLock::new(|| {
    std::env::var_os("ZELDA_NVN_ADAPTIVE_CPU_SOURCE").as_deref() == Some("1".as_ref())
});

pub(super) fn enabled() -> bool {
    *ENABLED
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Key {
    pool: u64,
    start: u64,
    end: u64,
}

impl Key {
    pub(super) fn eligible(pool: &Pool, input: &Range<u64>) -> bool {
        pool.direct_cached_seed() && input.end - input.start >= MIN_BYTES
    }

    fn new(pool: u64, range: Range<u64>) -> Option<Self> {
        let start = range.start.checked_next_multiple_of(PAGE_SIZE)?;
        let end = (range.end & !(PAGE_SIZE - 1)).min(start.saturating_add(MAX_BYTES));
        (end.saturating_sub(start) >= MIN_BYTES).then_some(Self { pool, start, end })
    }

    pub(super) fn range(self) -> Range<u64> {
        self.start..self.end
    }

    pub(super) fn pages(self) -> u64 {
        (self.end - self.start) / PAGE_SIZE
    }

    pub(super) fn writer(self, writes: &[CpuSpan]) -> bool {
        writes
            .iter()
            .any(|write| write.range.start < self.end && self.start < write.range.end)
    }

    fn contained(self, pool: u64, range: &Range<u64>) -> bool {
        self.pool == pool && range.start <= self.start && self.end <= range.end
    }
}

#[derive(Default)]
struct Score {
    touched: u64,
    clean: u32,
    scan_ns: u64,
    debt_ns: u64,
}

struct Watch {
    key: Key,
    lease: CpuSourceLease,
    last_lend: u64,
    saved_ns: u64,
    scan_ns: u64,
    capture_ns: u64,
    retiring: bool,
}

#[derive(Default)]
pub(super) struct Policy {
    epoch: u64,
    candidates: BTreeMap<Key, Score>,
    active: Vec<Watch>,
    capture_ns_per_mib: u64,
}

impl Policy {
    pub(super) fn maintain(&mut self, space: &mut memory::AddressSpace) {
        self.epoch += 1;
        let current = self.epoch;
        let mut index = 0;
        while index < self.active.len() {
            let watch = &self.active[index];
            if (watch.retiring
                || !watch.lease.is_valid()
                || current - watch.last_lend >= IDLE_OBSERVATIONS)
                && self.try_retire(space, index, "expired")
            {
                continue;
            }
            index += 1;
        }
    }

    pub(super) fn active(&self, pool: u64, input: &Range<u64>) -> Option<Key> {
        self.active
            .iter()
            .find(|watch| !watch.retiring && watch.key.contained(pool, input))
            .map(|w| w.key)
    }

    pub(super) fn nomination(&self, pool: u64, input: &Range<u64>) -> Option<Key> {
        let first = Key {
            pool,
            start: input.start,
            end: 0,
        };
        let threshold = |key: Key| {
            self.capture_ns_per_mib.max(250_000) * (key.end - key.start).div_ceil(1 << 20)
        };
        self.candidates
            .range(first..)
            .take_while(|(k, _)| k.pool == pool && k.start < input.end)
            .filter(|(k, s)| {
                k.contained(pool, input)
                    && s.clean >= MIN_CLEAN_USES
                    && s.scan_ns >= threshold(**k).saturating_add(s.debt_ns)
            })
            .max_by_key(|(_, s)| s.scan_ns.saturating_sub(s.debt_ns))
            .map(|(&k, _)| k)
    }

    pub(super) fn observe(
        &mut self,
        pool: u64,
        input: &Range<u64>,
        changed: &sources::Updates,
        from: usize,
        writes: &[CpuSpan],
        scans: &[Option<memory::CpuAsyncWatchSpan>],
        scanned_pages: u64,
        ns: u64,
    ) {
        if scanned_pages < MIN_BYTES / PAGE_SIZE {
            return;
        }
        // The original visit emits changed fragments in increasing order.
        // Prefer the longest truly reused gap, not a whole pool or address.
        let mut best = None::<Key>;
        let mut consider = |range: Range<u64>| {
            for scan in scans.iter().flatten().filter(|scan| scan.shared) {
                let bounds = range.start.max(scan.start)..range.end.min(scan.end);
                if let Some(key) = Key::new(pool, bounds)
                    && !key.writer(writes)
                    && key.pages() <= scanned_pages
                    && best.is_none_or(|prior| key.pages() > prior.pages())
                {
                    best = Some(key);
                }
            }
        };
        let mut at = input.start;
        for (_, part, _) in &changed[from..] {
            consider(at..part.start);
            at = at.max(part.end);
        }
        consider(at..input.end);
        // Any changed fragment invalidates earlier candidate scoring that
        // depended on its observed stability, even if a different gap wins.
        let first = Key {
            pool,
            start: 0,
            end: 0,
        };
        for (key, score) in self
            .candidates
            .range_mut(first..)
            .take_while(|(key, _)| key.pool == pool)
        {
            if key.writer(writes)
                || changed[from..]
                    .iter()
                    .any(|(_, x, _)| x.start < key.end && key.start < x.end)
            {
                score.clean = 0;
                score.scan_ns = 0;
            }
        }
        if let Some(key) = best {
            if self.candidates.len() >= MAX_CANDIDATES && !self.candidates.contains_key(&key) {
                if let Some(key) = self
                    .candidates
                    .iter()
                    .min_by_key(|(_, s)| s.touched)
                    .map(|(&k, _)| k)
                {
                    self.candidates.remove(&key);
                }
            }
            let score = self.candidates.entry(key).or_default();
            score.touched = self.epoch;
            score.clean = score.clean.saturating_add(1);
            let sample = ns.saturating_mul(key.pages()) / scanned_pages.max(key.pages());
            score.scan_ns = score.scan_ns.saturating_add(sample);
        }
    }

    pub(super) fn admitted(&mut self, key: Key, lease: CpuSourceLease, capture_ns: u64) {
        let mib = (key.end - key.start).div_ceil(1 << 20);
        self.capture_ns_per_mib = (self.capture_ns_per_mib + capture_ns / mib).div_ceil(2);
        let score = self.candidates.remove(&key).unwrap_or_default();
        self.active.push(Watch {
            key,
            lease,
            last_lend: self.epoch,
            saved_ns: 0,
            scan_ns: score.scan_ns / u64::from(score.clean.max(1)),
            capture_ns,
            retiring: false,
        });
    }

    pub(super) fn declined(&mut self, key: Key) {
        if let Some(score) = self.candidates.get_mut(&key) {
            score.clean = 0;
            score.scan_ns = 0;
        }
    }

    pub(super) fn lent(&mut self, key: Key) {
        if let Some(watch) = self.active.iter_mut().find(|w| w.key == key) {
            watch.saved_ns = watch.saved_ns.saturating_add(watch.scan_ns);
            watch.last_lend = self.epoch;
        }
    }

    pub(super) fn abandon(
        &mut self,
        space: &mut memory::AddressSpace,
        key: Key,
        reason: &'static str,
    ) {
        if let Some(index) = self.active.iter().position(|w| w.key == key) {
            self.try_retire(space, index, reason);
        }
    }

    pub(super) fn owns_pool(&self, pool: u64) -> bool {
        self.active.iter().any(|w| w.key.pool == pool)
    }

    pub(super) fn retire_pool(&mut self, space: &mut memory::AddressSpace, pool: u64) {
        let mut index = 0;
        while index < self.active.len() {
            if self.active[index].key.pool == pool && self.try_retire(space, index, "pool-retired")
            {
                continue;
            }
            index += 1;
        }
        self.forget_pool(pool);
    }

    pub(super) fn forget_pool(&mut self, pool: u64) {
        self.candidates.retain(|k, _| k.pool != pool);
    }

    fn try_retire(
        &mut self,
        space: &mut memory::AddressSpace,
        index: usize,
        reason: &'static str,
    ) -> bool {
        let watch = &mut self.active[index];
        let key = watch.key;
        if !watch.retiring {
            watch.retiring = true;
            platform::frame_trace::event(
                "nvn_source_watch",
                format_args!(
                    "pool={} cpu={:#x} bytes={} result={reason} model_saved_ns={} capture_ns={}",
                    key.pool,
                    key.start,
                    key.end - key.start,
                    watch.saved_ns,
                    watch.capture_ns,
                ),
            );
        }
        let Some(cost_ns) = space.retire_cpu_source(&key.range(), &watch.lease) else {
            return false;
        };
        let debt = watch
            .capture_ns
            .saturating_add(cost_ns)
            .saturating_sub(watch.saved_ns);
        self.active.swap_remove(index);
        if debt != 0 && reason != "pool-retired" && self.candidates.len() < MAX_CANDIDATES {
            let score = self.candidates.entry(key).or_default();
            score.debt_ns = score.debt_ns.max(debt);
            score.touched = self.epoch;
        }
        true
    }
}
