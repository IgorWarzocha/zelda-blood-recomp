//! Cache immutable typed binding structure, never native resources or contents.
use super::*;
use crate::native::replay::phase_profile::Span;
use std::collections::HashMap;
mod build;
mod generation;
mod journal;
mod packet;
use generation::Generation;
pub(in crate::native::replay) use packet::StagePackets;

fn advance_plan_phase(timing: &mut Option<&mut Span>, phase: &'static str) {
    if let Some(timing) = timing.as_deref_mut() {
        timing.advance(phase);
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Key {
    source: [u8; 32],
    texture_pool: Option<(u64, u32)>,
    sampler_pool: Option<(u64, u32)>,
    words: Vec<handles::Word>,
}

impl Key {
    pub(super) fn new(executor: &Executor, source: &n::Source, words: Vec<handles::Word>) -> Self {
        let pool = |p: DescriptorPoolRef| (p.addr.value(), p.count);
        Self {
            // Includes control, code and paired task source. Analysis is an
            // immutable property of this exact original source identity.
            source: source.identity(),
            texture_pool: executor.images.texture_pool.map(pool),
            sampler_pool: executor.images.sampler_pool.map(pool),
            words,
        }
    }
    pub(super) fn words(&self) -> &[handles::Word] {
        &self.words
    }
}

/// One graphics attempt's original logical plan observation. It grants neither
/// physical resources nor a cross-operation source/handle proof.
#[derive(Clone)]
pub(in crate::native::replay::native_shader) struct Validation {
    source: [u8; 32],
    texture_pool: Option<(u64, u32)>,
    sampler_pool: Option<(u64, u32)>,
    generation: Generation,
    admissions: Arc<[diagnostics::Admission]>,
}

impl Validation {
    fn new(key: &Key, generation: Generation, admissions: Arc<[diagnostics::Admission]>) -> Self {
        Self {
            source: key.source,
            texture_pool: key.texture_pool,
            sampler_pool: key.sampler_pool,
            generation,
            admissions,
        }
    }

    fn matches(&self, executor: &Executor, source: &n::Source) -> bool {
        let pool = |p: DescriptorPoolRef| (p.addr.value(), p.count);
        self.source == source.identity()
            && self.texture_pool == executor.images.texture_pool.map(pool)
            && self.sampler_pool == executor.images.sampler_pool.map(pool)
    }
}

struct Entry {
    plan: Arc<Plan>,
    admissions: Arc<[diagnostics::Admission]>,
    validated: Generation,
    used_at: u64,
}

#[derive(Clone, Copy)]
enum Miss {
    Cold,
    Definitions,
    Mappings,
    Null,
    Race,
}

#[derive(Default)]
pub(in crate::native::replay) struct Plans {
    entries: HashMap<Key, Entry>,
    empty: Arc<Plan>,
    pub(super) maps: maps::Maps,
    uses: u64,
    source_union_uses: u64,
    hits: u64,
    misses: [u64; 5],
    outside_changes_reused: u64,
    definition_checks: u64,
    mapping_checks: u64,
    evicted: u64,
    raced_builds: u64,
    sampled_shape_attempts: u64,
    sampled_shape_built: u64,
    sampled_shape_hits: u64,
    sampled_shape_races: u64,
    exact_builds: u64,
    journal: journal::Journal,
    packets: packet::Counts,
}

impl Plans {
    pub(super) fn scene_key(&self, plan: &Arc<Plan>, source: [u8; 32]) -> Option<&Key> {
        self.entries.iter().find_map(|(key, entry)| {
            (key.source == source && Arc::ptr_eq(plan, &entry.plan)).then_some(key)
        })
    }

    fn get(&mut self, key: &Key) -> Option<(Arc<Plan>, Generation, Arc<[diagnostics::Admission]>)> {
        let entry = self.entries.get_mut(key)?;
        entry.used_at = self.uses;
        Some((
            entry.plan.clone(),
            entry.validated,
            entry.admissions.clone(),
        ))
    }
    fn insert(
        &mut self,
        key: Key,
        plan: Arc<Plan>,
        generation: Generation,
        admissions: Arc<[diagnostics::Admission]>,
        observed: bool,
    ) {
        // Only CPU binding metadata is discarded. Existing physical command
        // users and their fault/publication tickets are not owned here.
        if self.entries.len() >= 128 && !self.entries.contains_key(&key) {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used_at)
                .map(|(key, _)| key.clone())
            {
                if self.journal.recording()
                    && let Some(entry) = self.entries.get(&oldest)
                {
                    self.journal
                        .evicted(observed, &oldest, &entry.plan.dependencies);
                }
                self.entries.remove(&oldest);
                self.evicted += 1;
            }
        }
        self.entries.insert(
            key,
            Entry {
                plan,
                admissions,
                validated: generation,
                used_at: self.uses,
            },
        );
    }
    fn record(&mut self, miss: Option<Miss>, plan: &Plan) {
        self.uses = self.uses.saturating_add(1);
        self.source_union_uses = self
            .source_union_uses
            .saturating_add(u64::from(plan.abi == "source-union-d2"));
        self.hits = self.hits.saturating_add(u64::from(miss.is_none()));
        self.sampled_shape_hits += u64::from(miss.is_none() && plan.sampled.is_some());
        if let Some(miss) = miss {
            self.misses[miss as usize] += 1;
        }
        if self.uses.is_power_of_two() {
            eprintln!(
                "nvn: sampled binding shape attempts={} compact_builds={} compact_plan_hits={} closing_races={} exact_builder_calls={}; shared source layout, fresh live slot and backing admission",
                self.sampled_shape_attempts,
                self.sampled_shape_built,
                self.sampled_shape_hits,
                self.sampled_shape_races,
                self.exact_builds
            );
            eprintln!(
                "nvn: image ABI uses={} source_union_d2={} exact={} latest={}; queued admission retained",
                self.uses,
                self.source_union_uses,
                self.uses - self.source_union_uses,
                plan.abi
            );
            eprintln!(
                "nvn: EXPERIMENT dependency-keyed image/sampler plans uses={} reused={} rebuilt={} cached={} misses=[cold:{},definitions:{},mappings:{},null:{},race:{}] outside_changes_reused={} definition_checks={} mapping_checks={} lru_evicted={} raced_builds={} latest_groups={} latest_images={} latest_descriptor_capacity={} latest_samplers={}; exact mutation ranges, live queued handles/counter/null/resource admission retained",
                self.uses,
                self.hits,
                self.uses - self.hits,
                self.entries.len(),
                self.misses[0],
                self.misses[1],
                self.misses[2],
                self.misses[3],
                self.misses[4],
                self.outside_changes_reused,
                self.definition_checks,
                self.mapping_checks,
                self.evicted,
                self.raced_builds,
                plan.specializations().len(),
                (0..plan.specializations().len())
                    .flat_map(|group| plan.image_entries(group))
                    .filter(|entry| entry.handle != u32::MAX)
                    .count(),
                (0..plan.specializations().len())
                    .map(|group| plan.image_entries(group).len())
                    .sum::<usize>(),
                plan.sampler_entries().len(),
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay) fn prepare_native_graphics_images<'a>(
        &mut self,
        runtime: &Runtime,
        sources: impl IntoIterator<Item = &'a n::Source>,
        attachments: &[crate::record::AttachedTexture],
        timing: &mut Span,
    ) -> Result<Vec<StageImages>, Error> {
        let sources: Vec<_> = sources.into_iter().collect();
        timing.advance("image-handle-inputs");
        let (inputs, recovery) = HandleInputs::new(self, runtime, &sources, attachments)?;
        timing.advance("image-stage-plans");
        let mut plans = Vec::new();
        for source in sources {
            let analysis = source.analysis().map_err(|error| {
                Error::Unsupported(format!("native graphics image analysis: {error:?}"))
            })?;
            let mut banks = Banks::new(analysis.program);
            banks.handle_inputs = inputs.clone();
            banks.handle_recovery = recovery;
            let (image_plan, validation) = self.native_image_plan_validated(
                runtime,
                source,
                &analysis,
                &mut banks,
                true,
                Some(&mut *timing),
            )?;
            plans.push(StageImages {
                source: source.identity(),
                image_plan,
                banks,
                image_validation: validation.filter(|_| immutable_inputs(&analysis)),
            });
        }
        timing.advance("image-source-visibility");
        let candidates = plans
            .iter()
            .flat_map(|plan| plan.image_plan.schedule.images().iter().copied());
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = self.prepare_texture_source_visibility(runtime, candidates);
        self.preparing_image_consumer = previous;
        result.map(|()| plans)
    }

    pub(in crate::native::replay::native_shader) fn native_image_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &mut Banks,
    ) -> Result<Arc<Plan>, Error> {
        self.native_image_plan_for(runtime, source, analysis, banks, true)
    }

    pub(in crate::native::replay::native_shader) fn native_image_plan_for(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &mut Banks,
        protect: bool,
    ) -> Result<Arc<Plan>, Error> {
        self.native_image_plan_validated(runtime, source, analysis, banks, protect, None)
            .map(|(plan, _)| plan)
    }

    fn native_image_plan_validated(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &mut Banks,
        protect: bool,
        mut timing: Option<&mut Span>,
    ) -> Result<(Arc<Plan>, Option<Validation>), Error> {
        if analysis.images.is_empty() || self.images.texture_pool.is_none() {
            return Ok((self.native_image_plans.empty.clone(), None));
        }
        // Keyed diagnostics need the ordinary lookup's exact word sequence.
        // Companion execution consumes the freshly admitted physical resources,
        // not a cache key. Its original immutable selections may use packets.
        let use_packet = protect
            && !self.native_image_plans.journal.requested()
            && !self.scene_image_plan_keys_required();
        if use_packet {
            advance_plan_phase(&mut timing, "image-plan-packet");
            if let Some((plan, validation)) =
                self.borrow_native_image_packet(runtime, source, analysis.program.stage, banks)?
            {
                advance_plan_phase(&mut timing, "image-plan-protection");
                diagnostics::record(source.identity(), &validation.admissions);
                self.protect_image_plan(&plan);
                advance_plan_phase(&mut timing, "image-stage-plans");
                return Ok((plan, Some(validation)));
            }
        }
        // These words are resolved afresh from authoritative queued inputs.
        // GPU-owned words remain opaque, not later CPU-value guesses.
        advance_plan_phase(&mut timing, "image-plan-handles");
        let words = self.native_image_handle_words(runtime, source, analysis, banks)?;
        advance_plan_phase(&mut timing, "image-plan-cache");
        let generation = Generation::read(runtime)?;
        let key = Key::new(self, source, words);
        let observed = self
            .native_image_plans
            .journal
            .begin(timing.as_deref().map(Span::collecting), &key);
        let mut miss = Miss::Cold;
        if let Some((plan, validated, admissions)) = self.native_image_plans.get(&key) {
            let definitions = validated.definitions != generation.definitions;
            let mappings = validated.mappings != generation.mappings;
            self.native_image_plans.definition_checks += u64::from(definitions);
            self.native_image_plans.mapping_checks += u64::from(mappings);
            miss = match generation.rejection(runtime, &plan, validated)? {
                Some(rejected) => rejected,
                None => {
                    self.native_image_plans
                        .entries
                        .get_mut(&key)
                        .unwrap()
                        .validated = generation;
                    self.native_image_plans.outside_changes_reused +=
                        u64::from(definitions || mappings);
                    self.native_image_plans.record(None, &plan);
                    self.native_image_plans.journal.hit(observed);
                    advance_plan_phase(&mut timing, "image-plan-protection");
                    if protect {
                        diagnostics::record(source.identity(), &admissions);
                        self.protect_image_plan(&plan);
                    }
                    advance_plan_phase(&mut timing, "image-stage-plans");
                    let validation = Validation::new(&key, generation, admissions);
                    if use_packet {
                        self.retain_native_image_packet(
                            analysis,
                            banks,
                            &plan,
                            &validation,
                            key.words(),
                        );
                    }
                    return Ok((plan, Some(validation)));
                }
            };
        }
        self.native_image_plans.journal.miss(observed, &key, miss);
        advance_plan_phase(&mut timing, "image-plan-build");
        let sampled_capacity = self
            .gpu
            .native_sampled_capacity_limit(analysis.program.stage != n::Stage::Compute);
        let (plan, admissions, stable) = self.construct_native_image_plan(
            runtime,
            source,
            analysis,
            key.words(),
            sampled_capacity,
            generation,
        )?;
        let admissions: Arc<[diagnostics::Admission]> = admissions.into();
        let plan = Arc::new(plan);
        // Frontend publications can proceed while the renderer is lent. Never
        // memoize a construction that straddled a definition or mapping change.
        self.native_image_plans
            .journal
            .built(observed, &plan.dependencies, stable, plan.abi);
        let validation = stable.then(|| Validation::new(&key, generation, admissions.clone()));
        if use_packet && let Some(validation) = &validation {
            self.retain_native_image_packet(analysis, banks, &plan, validation, key.words());
        }
        if stable {
            self.native_image_plans.insert(
                key,
                Arc::clone(&plan),
                generation,
                Arc::clone(&admissions),
                observed,
            );
        } else {
            self.native_image_plans.raced_builds += 1;
        }
        self.native_image_plans.record(Some(miss), &plan);
        advance_plan_phase(&mut timing, "image-plan-protection");
        if protect {
            diagnostics::record(source.identity(), &admissions);
            self.protect_image_plan(&plan);
        }
        advance_plan_phase(&mut timing, "image-stage-plans");
        Ok((plan, validation))
    }

    /// Only original immutable handle inputs carried by StageImages enter here.
    /// Counters, null bytes and descriptor/mapping generations remain live.
    pub(in crate::native::replay::native_shader) fn refresh_native_image_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
        banks: &mut Banks,
        plan: &Arc<Plan>,
        mut validation: Validation,
    ) -> Result<(Arc<Plan>, Option<Validation>), Error> {
        if validation.matches(self, source) {
            let generation = Generation::read(runtime)?;
            let definitions = validation.generation.definitions != generation.definitions;
            let mappings = validation.generation.mappings != generation.mappings;
            self.native_image_plans.definition_checks += u64::from(definitions);
            self.native_image_plans.mapping_checks += u64::from(mappings);
            if generation
                .rejection(runtime, plan, validation.generation)?
                .is_none()
            {
                validation.generation = generation;
                self.native_image_plans.outside_changes_reused +=
                    u64::from(definitions || mappings);
                self.native_image_plans.record(None, plan);
                diagnostics::record(source.identity(), &validation.admissions);
                self.protect_image_plan(plan);
                observe_operation_plan(true);
                return Ok((plan.clone(), Some(validation)));
            }
        }
        // A rejected operation observation cannot renew its old witness.
        observe_operation_plan(false);
        self.native_image_plan_validated(runtime, source, analysis, banks, true, None)
    }

    fn protect_image_plan(&mut self, plan: &Plan) {
        // Retain whole-stage protection on both hits and misses, before the
        // first view can perform residency/eviction or ownership transitions.
        for &serial in plan.schedule.protected() {
            self.protect_texture(serial);
        }
    }
}

fn observe_operation_plan(reused: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static REUSED: AtomicU64 = AtomicU64::new(0);
    REUSED.fetch_add(u64::from(reused), Relaxed);
    let calls = CALLS.fetch_add(1, Relaxed) + 1;
    if calls.is_power_of_two() {
        let retained = REUSED.load(Relaxed);
        eprintln!(
            "nvn: operation image plans checks={calls} reused={retained} selection_fallbacks={}; immutable handles only, fresh counter/null/descriptor/mapping checks, no resource or completion grant",
            calls.saturating_sub(retained),
        );
    }
}
