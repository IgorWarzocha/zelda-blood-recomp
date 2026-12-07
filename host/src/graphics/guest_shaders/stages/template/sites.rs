//! The last qualified variant stays with its recorder ordinal. Other variants
//! compete across ordinals for one optional site-metadata budget.
use super::*;
use platform::fast_hash::FastHashMap;
use std::sync::atomic::Ordering::Relaxed;

mod retention;
pub(super) use retention::AlternateSites;
use retention::Ordinal;
pub(in crate::graphics) use retention::Retired;

pub(in crate::graphics) struct StageProcedure {
    pub program: Arc<StageTemplate>,
    pub site: StageSite,
}

impl StageProcedure {
    const INLINE_BYTES: u64 =
        (StageSite::INLINE_BYTES + size_of::<Self>() + 2 * size_of::<usize>()) as u64;

    fn reservation(&self) -> u64 {
        const MIN_BYTES: u64 = 8 << 10;
        let roots = self.program.program.analysis.indexed_global_roots.len();
        // Reserve for site-private owners, index slack, and declared buffer owners.
        // Shared programs and physical storage have their own ledgers.
        (Self::INLINE_BYTES
            + 6 * size_of::<usize>() as u64
            + roots as u64 * (4 * size_of::<Window>() as u64))
            .max(MIN_BYTES)
    }
}

#[derive(Default)]
struct Variants {
    sources: FastHashMap<usize, Vec<Arc<StageProcedure>>>,
    charge: u64,
    len: u64,
    vector_bytes: usize,
}

impl Variants {
    fn remember(&mut self, owner: Arc<StageProcedure>) {
        let declarations = self
            .sources
            .entry(Arc::as_ptr(&owner.program.source) as usize)
            .or_default();
        self.charge += owner.reservation();
        self.len += 1;
        let capacity = declarations.capacity();
        declarations.push(owner);
        self.vector_bytes +=
            (declarations.capacity() - capacity) * size_of::<Arc<StageProcedure>>();
    }

    fn index_bound_bytes(&self) -> usize {
        self.vector_bytes
            + 2 * self.sources.capacity() * (size_of::<(usize, Vec<Arc<StageProcedure>>)>() + 1)
    }

    fn lend(
        &self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> Option<Arc<StageProcedure>> {
        self.sources
            .get(&(Arc::as_ptr(source) as usize))?
            .iter()
            .find(|owner| owner.program.qualifies(source, graphics))
            .cloned()
    }
}

#[derive(Default)]
pub(in crate::graphics) struct StageProcedures {
    current: Option<Arc<StageProcedure>>,
    /// Second inline MRU slot so alternating 2-variant draw sites swap lock-free
    /// without touching the global `alternate.budget.store` mutex or dropping `Arc`s.
    previous: Option<Arc<StageProcedure>>,
    alternates: Option<Ordinal>,
}

impl StageProcedures {
    pub fn extend_sites(&self, sites: &mut Vec<StageSite>) {
        if let Some(current) = &self.current {
            sites.push(current.site.clone());
            if let Some(prev) = &self.previous
                && !Arc::ptr_eq(prev, current)
            {
                sites.push(prev.site.clone());
            }
            if let Some(alternate) = &self.alternates
                && let Some(variants) = alternate.budget.store.lock().unwrap().peek(alternate.id)
            {
                sites.extend(
                    variants
                        .sources
                        .values()
                        .flatten()
                        .filter(|owner| {
                            !Arc::ptr_eq(owner, current)
                                && self
                                    .previous
                                    .as_ref()
                                    .is_none_or(|prev| !Arc::ptr_eq(owner, prev))
                        })
                        .map(|owner| owner.site.clone()),
                );
            }
        }
    }

    pub fn knows_source(&self, source: &Arc<n::Source>) -> bool {
        self.current
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(&owner.program.source, source))
            || self
                .previous
                .as_ref()
                .is_some_and(|owner| Arc::ptr_eq(&owner.program.source, source))
            || self.alternates.as_ref().is_some_and(|alternate| {
                alternate
                    .budget
                    .store
                    .lock()
                    .unwrap()
                    .peek(alternate.id)
                    .is_some_and(|variants| {
                        variants
                            .sources
                            .contains_key(&(Arc::as_ptr(source) as usize))
                    })
            })
    }

    pub fn lend(
        &mut self,
        source: &Arc<n::Source>,
        graphics: Option<&Arc<GraphicsInterface>>,
    ) -> Option<Arc<StageProcedure>> {
        let current = self.current.as_ref()?;
        let owner = if current.program.qualifies(source, graphics) {
            if current.site.is_cold() {
                // Reused draw site (2nd execution): promote once to a warm site
                // with its own per-site `InputsState`, material cache, and lazy `Publication`.
                let warm = Arc::new(StageProcedure {
                    program: current.program.clone(),
                    site: StageSite::warm(),
                });
                self.current = Some(warm.clone());
                warm
            } else {
                current.clone()
            }
        } else if self
            .previous
            .as_ref()
            .is_some_and(|prev| prev.program.qualifies(source, graphics))
        {
            std::mem::swap(&mut self.current, &mut self.previous);
            let promoted = self.current.as_ref().unwrap();
            if promoted.site.is_cold() {
                let warm = Arc::new(StageProcedure {
                    program: promoted.program.clone(),
                    site: StageSite::warm(),
                });
                self.current = Some(warm.clone());
                warm
            } else {
                promoted.clone()
            }
        } else {
            let alternate = self.alternates.as_ref()?;
            let store = alternate.budget.store.lock().unwrap();
            let owner = store.get(alternate.id)?.lend(source, graphics)?;
            drop(store);
            if platform::frame_trace::configured() {
                owner.program.counts.site_returns.fetch_add(1, Relaxed);
            }
            let displaced = self.current.replace(owner.clone());
            self.previous = displaced;
            owner
        };
        if platform::frame_trace::configured() {
            let counts = &owner.program.counts;
            counts.site_lends.fetch_add(1, Relaxed);
            if let (Some(a), Some(b)) = (&owner.program.graphics, graphics)
                && !Arc::ptr_eq(a, b)
            {
                counts.site_interface_lends.fetch_add(1, Relaxed);
            }
        }
        Some(owner)
    }

    /// The caller drops displaced optional owners after its procedure lock.
    pub fn install(
        &mut self,
        program: Arc<StageTemplate>,
        shaders: &State,
    ) -> (Arc<StageProcedure>, Retired) {
        let mut retired = Retired::default();
        if self.current.is_some()
            && let Some(owner) = self.lend(&program.source, program.graphics.as_ref())
        {
            return (owner, retired);
        }
        if platform::frame_trace::configured() {
            program.counts.site_builds.fetch_add(1, Relaxed);
        }
        let owner = Arc::new(StageProcedure {
            program,
            site: StageSite::cold(),
        });
        let Some(previous) = self.current.replace(owner.clone()) else {
            return (owner, retired);
        };
        self.previous = Some(previous.clone());
        let had_ordinal = self.alternates.is_some();
        let alternate = self
            .alternates
            .get_or_insert_with(|| shaders.recipes.templates.sites.ordinal());
        let evicted = alternate.install(had_ordinal, previous, owner.clone(), &mut retired);
        if evicted != 0 && platform::frame_trace::configured() {
            owner
                .program
                .counts
                .site_evictions
                .fetch_add(evicted, Relaxed);
        }
        (owner, retired)
    }
}
