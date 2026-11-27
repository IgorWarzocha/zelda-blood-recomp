//! The last qualified variant stays with its recorder ordinal. Other variants
//! compete across ordinals for one optional site-metadata budget.
use super::*;
use quick_cache::{DefaultHashBuilder, Lifecycle, Weighter, unsync};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const SITE_BYTES: u64 = 8 * 1024;
const ALTERNATE_BYTES: u64 = 32 * 1024 * 1024;

pub(in crate::graphics) struct StageProcedure {
    pub program: Arc<StageTemplate>,
    pub site: StageSite,
}

impl StageProcedure {
    // Charge the original site allocation, procedure, group/container slack
    // and a geometry allowance. The program ledger counts shared immutable
    // programs once; the device publication owner charges physical backing.
    const CHARGE: u64 =
        (StageSite::INLINE_BYTES + size_of::<Self>() + 8 * size_of::<usize>()) as u64;

    fn charge(&self) -> u64 {
        let analysis = &self.program.program.analysis;
        let roots = analysis.global_roots.len() + analysis.indexed_global_roots.len();
        // Reserve for the captured root geometry and its projected windows.
        // These are per site; neither the shared source analysis nor physical
        // allocations are charged here.
        (Self::CHARGE + roots as u64 * (4 * size_of::<Window>() as u64)).max(SITE_BYTES)
    }
}

#[derive(Default)]
struct Variants {
    sources: HashMap<usize, Vec<Arc<StageProcedure>>>,
    charge: u64,
    len: u64,
}

impl Variants {
    fn remember(&mut self, owner: Arc<StageProcedure>) {
        let declarations = self
            .sources
            .entry(Arc::as_ptr(&owner.program.source) as usize)
            .or_default();
        if !declarations.iter().any(|old| Arc::ptr_eq(old, &owner)) {
            self.charge += owner.charge();
            self.len += 1;
            declarations.push(owner);
        }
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

struct Weight;
impl Weighter<u64, Variants> for Weight {
    fn weight(&self, _: &u64, variants: &Variants) -> u64 {
        variants.charge
    }
}

struct Retire;
#[derive(Default)]
pub(in crate::graphics) struct Retired(Vec<Variants>);

impl Lifecycle<u64, Variants> for Retire {
    type RequestState = Retired;
    fn on_evict(&self, retired: &mut Retired, _: u64, variants: Variants) {
        retired.0.push(variants);
    }
}

type Cache = unsync::Cache<u64, Variants, Weight, DefaultHashBuilder, Retire>;

pub(super) struct AlternateSites {
    ordinal: AtomicU64,
    peak: AtomicU64,
    cache: Mutex<Cache>,
}

impl Default for AlternateSites {
    fn default() -> Self {
        Self {
            ordinal: AtomicU64::new(0),
            peak: AtomicU64::new(0),
            cache: Mutex::new(Cache::with(
                1024,
                ALTERNATE_BYTES,
                Weight,
                DefaultHashBuilder::default(),
                Retire,
            )),
        }
    }
}

impl AlternateSites {
    pub(super) fn report(&self, previous_requests: u64) {
        let (groups, bytes) = {
            let cache = self.cache.lock().unwrap();
            (cache.len(), cache.weight())
        };
        let sampled_peak = self.peak.fetch_max(bytes, Relaxed).max(bytes);
        platform::frame_trace::event(
            "nvn_stage_site_retention",
            format_args!(
                "previous_requests={previous_requests} alternate_groups={groups} alternate_charged_bytes={bytes} alternate_sampled_peak_bytes={sampled_peak} alternate_limit_bytes={ALTERNATE_BYTES}",
            ),
        );
    }
}

struct Alternates {
    budget: Arc<AlternateSites>,
    id: u64,
}

impl Drop for Alternates {
    fn drop(&mut self) {
        let removed = self.budget.cache.lock().unwrap().remove(&self.id);
        drop(removed);
    }
}

#[derive(Default)]
pub(in crate::graphics) struct StageProcedures {
    current: Option<Arc<StageProcedure>>,
    alternates: Option<Alternates>,
}

impl StageProcedures {
    pub fn extend_sites(&self, sites: &mut Vec<StageSite>) {
        if let Some(current) = &self.current {
            sites.push(current.site.clone());
            if let Some(alternate) = &self.alternates
                && let Some(variants) = alternate.budget.cache.lock().unwrap().peek(&alternate.id)
            {
                sites.extend(
                    variants
                        .sources
                        .values()
                        .flatten()
                        .filter(|owner| !Arc::ptr_eq(owner, current))
                        .map(|owner| owner.site.clone()),
                );
            }
        }
    }

    pub fn knows_source(&self, source: &Arc<n::Source>) -> bool {
        self.current
            .as_ref()
            .is_some_and(|owner| Arc::ptr_eq(&owner.program.source, source))
            || self.alternates.as_ref().is_some_and(|alternate| {
                alternate
                    .budget
                    .cache
                    .lock()
                    .unwrap()
                    .peek(&alternate.id)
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
            current.clone()
        } else {
            let alternate = self.alternates.as_ref()?;
            let cache = alternate.budget.cache.lock().unwrap();
            let owner = cache.get(&alternate.id)?.lend(source, graphics)?;
            owner.program.counts.site_returns.fetch_add(1, Relaxed);
            self.current = Some(owner.clone());
            owner
        };
        let counts = &owner.program.counts;
        counts.site_lends.fetch_add(1, Relaxed);
        if let (Some(a), Some(b)) = (&owner.program.graphics, graphics)
            && !Arc::ptr_eq(a, b)
        {
            counts.site_interface_lends.fetch_add(1, Relaxed);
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
        if let Some(owner) = self.lend(&program.source, program.graphics.as_ref()) {
            return (owner, retired);
        }
        program.counts.site_builds.fetch_add(1, Relaxed);
        let owner = Arc::new(StageProcedure {
            program,
            site: StageSite::default(),
        });
        let Some(previous) = self.current.replace(owner.clone()) else {
            return (owner, retired);
        };
        let budget = &shaders.recipes.templates.sites;
        let alternate = self.alternates.get_or_insert_with(|| Alternates {
            id: budget.ordinal.fetch_add(1, Relaxed),
            budget: budget.clone(),
        });
        let mut cache = alternate.budget.cache.lock().unwrap();
        let mut variants = cache
            .remove(&alternate.id)
            .map_or_else(Variants::default, |(_, old)| old);
        variants.remember(previous);
        variants.remember(owner.clone());
        cache.insert_with_lifecycle(alternate.id, variants, &mut retired);
        let evicted = retired.0.iter().map(|group| group.len - 1).sum::<u64>();
        owner
            .program
            .counts
            .site_evictions
            .fetch_add(evicted, Relaxed);
        (owner, retired)
    }
}
