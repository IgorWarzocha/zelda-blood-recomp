//! Pool identity, native ID and full backing aliases change together.
use super::{Error, Pool};
use crate::native::fast_map::FastMap;
use crate::native::replay::backing_index::{Owners, Ranges};
use crate::native::virtual_pool::Span;

#[derive(Default)]
pub(in crate::native::replay) struct Registry {
    readers: crate::native::source_receipt::Backings,
    pools: FastMap<u64, Pool>,
    ids: FastMap<u64, u64>,
    cpu_backings: Ranges,
    retirement_generation: Option<u64>,
    additions: u64,
    pub(super) faulted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) source_changes: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Registry {
    pub(in crate::native::replay) fn subscribe_source(
        &mut self,
        span: Span,
        receipt: &crate::native::source_receipt::Receipt,
    ) {
        self.readers.subscribe(span, receipt);
    }
    pub(in crate::native::replay) fn additions(&self) -> u64 {
        self.additions
    }

    pub(in crate::native::replay) fn has_distinct_alias(&self, span: Span) -> bool {
        span.cpu_address.is_some_and(|address| {
            self.cpu_backings
                .overlapping(address, span.size)
                .any(|serial| serial != span.serial)
        })
    }

    pub(in crate::native::replay) fn source_revision(&self) -> u64 {
        self.source_changes
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(in crate::native::replay) fn ensure_healthy(
        &self,
        runtime: &crate::native::Runtime,
    ) -> Result<(), Error> {
        runtime.ensure_replay_healthy()?;
        if self.faulted.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(())
    }
    pub(super) fn insert(&mut self, serial: u64, pool: Pool) {
        self.readers.invalidate(pool.shadow.span);
        assert_eq!(serial, pool.shadow.span.serial);
        assert!(!self.pools.contains_key(&serial));
        assert!(!self.ids.contains_key(&pool.id));
        if let Some(address) = pool.shadow.span.cpu_address {
            self.additions += 1;
            self.cpu_backings
                .insert(serial, address, pool.shadow.span.size);
        }
        self.ids.insert(pool.id, serial);
        self.pools.insert(serial, pool);
        self.retirement_generation = None;
    }
    pub(super) fn remove(&mut self, serial: &u64) {
        if let Some(pool) = self.pools.remove(serial) {
            self.readers.invalidate(pool.shadow.span);
            self.ids.remove(&pool.id);
            if let Some(address) = pool.shadow.span.cpu_address {
                self.cpu_backings.remove(*serial, address);
            }
            self.retirement_generation = None;
        }
    }
    pub(super) fn retirement_current(&self, generation: u64) -> bool {
        self.retirement_generation == Some(generation)
    }
    pub(super) fn retirement_checked(&mut self, generation: u64) {
        self.retirement_generation = Some(generation);
    }
    pub(in crate::native::replay) fn by_id(&self, id: u64) -> Option<&Pool> {
        self.ids.get(&id).and_then(|serial| self.pools.get(serial))
    }
    pub(in crate::native::replay) fn get(&self, serial: &u64) -> Option<&Pool> {
        self.pools.get(serial)
    }
    pub(super) fn contains_key(&self, serial: &u64) -> bool {
        self.pools.contains_key(serial)
    }
    pub(super) fn keys(&self) -> impl Iterator<Item = &u64> {
        self.pools.keys()
    }
    pub(in crate::native::replay) fn values(&self) -> impl Iterator<Item = &Pool> {
        self.pools.values()
    }
    pub(super) fn len(&self) -> usize {
        self.pools.len()
    }
    pub(in crate::native::replay) fn overlapping(
        &self,
        spans: &[Span],
    ) -> impl Iterator<Item = &Pool> {
        let mut owners = Owners::default();
        for span in spans.iter().filter(|span| span.size != 0) {
            let mut cpu_covered = false;
            // The serial registry already is the physical index: one whole
            // backing per pool, including those addressed by virtual spans.
            if let Some(pool) = self.pools.get(&span.serial) {
                let whole = pool.shadow.span;
                if whole.offset < span.offset.saturating_add(span.size)
                    && span.offset < whole.offset.saturating_add(whole.size)
                {
                    owners.insert(span.serial);
                    // The index maintains disjointness at insert/remove. A
                    // CPU query fully inside the already-selected owner can
                    // add nothing, regardless of this mapping's virtual name.
                    cpu_covered = self.cpu_backings.is_disjoint()
                        && whole.cpu_address.zip(span.cpu_address).is_some_and(
                            |(base, address)| {
                                address >= base
                                    && address.saturating_add(span.size)
                                        <= base.saturating_add(whole.size)
                            },
                        );
                }
            }
            if !cpu_covered && let Some(address) = span.cpu_address {
                for serial in self.cpu_backings.overlapping(address, span.size) {
                    owners.insert(serial);
                }
            }
        }
        owners.into_iter().map(|serial| &self.pools[&serial])
    }

    pub(super) fn overlapping_cpu(&self, ranges: &[(u64, u64)]) -> impl Iterator<Item = &Pool> {
        let mut owners = Owners::default();
        for &(address, size) in ranges {
            for serial in self.cpu_backings.overlapping(address, size) {
                owners.insert(serial);
            }
        }
        owners.into_iter().map(|serial| &self.pools[&serial])
    }
    pub(in crate::native::replay) fn pending_epoch(
        &self,
        spans: &[Span],
        same: Option<u64>,
    ) -> Result<Option<crate::native::ReplayEpoch>, Error> {
        if let [span] = spans {
            return self.pending_single_epoch(*span, same);
        }
        let mut dependency: Option<crate::native::ReplayEpoch> = None;
        for pool in self.overlapping(spans) {
            if Some(pool.shadow.span.serial) == same {
                continue;
            }
            if let Some(epoch) = pool.shadow.pending_epoch(spans)? {
                if dependency.is_none_or(|old| old.0 < epoch.0) {
                    dependency = Some(epoch);
                }
            }
        }
        Ok(dependency)
    }

    // Every distinct alias is in the CPU index once. Retain the registry
    // borrow through each fresh query and keep the original per-owner gates.
    fn pending_single_epoch(
        &self,
        span: Span,
        same: Option<u64>,
    ) -> Result<Option<crate::native::ReplayEpoch>, Error> {
        if span.size == 0 {
            return Ok(None);
        }
        let mut dependency: Option<crate::native::ReplayEpoch> = None;
        let mut physical_owner = false;
        if let Some(pool) = self.pools.get(&span.serial) {
            let whole = pool.shadow.span;
            if same != Some(span.serial) && super::shadow::overlaps(&whole, &span) {
                dependency = pool.shadow.pending_epoch(&[span])?;
                physical_owner = true;
            }
            // A disjoint CPU index cannot contain a different backing over
            // this exact subrange. This is also true when the physical pool
            // is explicitly excluded by the caller.
            if self.cpu_backings.is_disjoint()
                && whole
                    .cpu_address
                    .zip(span.cpu_address)
                    .is_some_and(|(base, address)| {
                        base <= address
                            && address.saturating_add(span.size) <= base.saturating_add(whole.size)
                    })
            {
                return Ok(dependency);
            }
        }
        let mut aliases = 0;
        if let Some(address) = span.cpu_address {
            for serial in self.cpu_backings.overlapping(address, span.size) {
                if serial == span.serial || Some(serial) == same {
                    continue;
                }
                aliases += 1;
                let pool = &self.pools[&serial];
                if let Some(epoch) = pool.shadow.pending_epoch(&[span])?
                    && dependency.is_none_or(|old| old.0 < epoch.0)
                {
                    dependency = Some(epoch);
                }
            }
        }
        observe_direct_aliases(physical_owner, aliases, dependency.is_some());
        Ok(dependency)
    }
}

impl std::ops::Index<&u64> for Registry {
    type Output = Pool;
    fn index(&self, serial: &u64) -> &Pool {
        &self.pools[serial]
    }
}

fn observe_direct_aliases(physical_owner: bool, aliases: u64, dependency: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static QUERIES: AtomicU64 = AtomicU64::new(0);
    static PHYSICAL_OWNERS: AtomicU64 = AtomicU64::new(0);
    static WITH_ALIASES: AtomicU64 = AtomicU64::new(0);
    static ALIAS_OWNERS: AtomicU64 = AtomicU64::new(0);
    static DEPENDENCIES: AtomicU64 = AtomicU64::new(0);
    if physical_owner {
        PHYSICAL_OWNERS.fetch_add(1, Relaxed);
    }
    if aliases != 0 {
        WITH_ALIASES.fetch_add(1, Relaxed);
        ALIAS_OWNERS.fetch_add(aliases, Relaxed);
    }
    if dependency {
        DEPENDENCIES.fetch_add(1, Relaxed);
    }
    let queries = QUERIES.fetch_add(1, Relaxed) + 1;
    if queries.is_power_of_two() {
        eprintln!(
            "nvn: direct pool alias visits queries={queries} physical_owners={} queries_with_aliases={} alias_owners={} dependency_queries={}; fresh single-span physical owner and distinct CPU aliases, exact exclusion and pending-writer queries; no overlap-list allocation, retained authority or completion",
            PHYSICAL_OWNERS.load(Relaxed),
            WITH_ALIASES.load(Relaxed),
            ALIAS_OWNERS.load(Relaxed),
            DEPENDENCIES.load(Relaxed),
        );
    }
}
