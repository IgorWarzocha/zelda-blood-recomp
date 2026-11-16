//! Pool identity, native ID and full backing aliases change together.
use super::{Error, Pool};
use crate::native::fast_map::FastMap;
use crate::native::replay::backing_index::BackingIndex;
use crate::native::virtual_pool::Span;

#[derive(Default)]
pub(in crate::native::replay) struct Registry {
    pools: FastMap<u64, Pool>,
    ids: FastMap<u64, u64>,
    backings: BackingIndex,
    retirement_generation: Option<u64>,
    pub(super) faulted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) source_changes: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Registry {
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
        assert_eq!(serial, pool.shadow.span.serial);
        assert!(!self.pools.contains_key(&serial));
        assert!(!self.ids.contains_key(&pool.id));
        self.backings.insert(serial, pool.shadow.span);
        self.ids.insert(pool.id, serial);
        self.pools.insert(serial, pool);
        self.retirement_generation = None;
    }
    pub(super) fn remove(&mut self, serial: &u64) {
        if let Some(pool) = self.pools.remove(serial) {
            self.ids.remove(&pool.id);
            self.backings.remove(serial);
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
    pub(in crate::native::replay) fn overlapping(
        &self,
        spans: &[Span],
    ) -> impl Iterator<Item = &Pool> {
        self.backings
            .overlapping(spans)
            .into_iter()
            .map(|serial| &self.pools[&serial])
    }
    pub(super) fn overlapping_cpu(&self, ranges: &[(u64, u64)]) -> impl Iterator<Item = &Pool> {
        self.backings
            .overlapping_cpu(ranges)
            .into_iter()
            .map(|serial| &self.pools[&serial])
    }
    pub(in crate::native::replay) fn pending_epoch(
        &self,
        spans: &[Span],
        same: Option<u64>,
    ) -> Result<Option<crate::native::ReplayEpoch>, Error> {
        if let [span] = spans
            && same == Some(span.serial)
        {
            return self.pending_cpu_alias_epoch(*span);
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

    // Registry insert owns the invariant owner == Shadow.span.serial. Thus
    // this one physical-index query could return only the excluded self owner.
    // Every distinct alias is in the CPU index, once. An immutable Registry
    // borrow retains each strong Pool/Arc<Shadow> while its fresh query runs.
    fn pending_cpu_alias_epoch(
        &self,
        span: Span,
    ) -> Result<Option<crate::native::ReplayEpoch>, Error> {
        let mut dependency: Option<crate::native::ReplayEpoch> = None;
        let mut aliases = 0;
        if let Some(address) = span.cpu_address {
            self.backings.try_visit_cpu(address, span.size, |serial| {
                if serial == span.serial {
                    return Ok(());
                }
                aliases += 1;
                let pool = &self.pools[&serial];
                if let Some(epoch) = pool.shadow.pending_epoch(&[span])?
                    && dependency.is_none_or(|old| old.0 < epoch.0)
                {
                    dependency = Some(epoch);
                }
                Ok::<(), Error>(())
            })?;
        }
        observe_direct_aliases(aliases, dependency.is_some());
        Ok(dependency)
    }
}

impl std::ops::Index<&u64> for Registry {
    type Output = Pool;
    fn index(&self, serial: &u64) -> &Pool {
        &self.pools[serial]
    }
}

fn observe_direct_aliases(aliases: u64, dependency: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static QUERIES: AtomicU64 = AtomicU64::new(0);
    static WITH_ALIASES: AtomicU64 = AtomicU64::new(0);
    static ALIAS_OWNERS: AtomicU64 = AtomicU64::new(0);
    static DEPENDENCIES: AtomicU64 = AtomicU64::new(0);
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
            "nvn: direct pool alias visits queries={queries} queries_with_aliases={} alias_owners={} dependency_queries={}; fresh single-span CPU aliases, excluded physical self owner, unchanged pending-writer queries; no retained authority or completion",
            WITH_ALIASES.load(Relaxed),
            ALIAS_OWNERS.load(Relaxed),
            DEPENDENCIES.load(Relaxed),
        );
    }
}
