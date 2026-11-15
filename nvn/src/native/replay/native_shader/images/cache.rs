//! Cache immutable typed binding structure, never native resources or contents.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Generation {
    definitions: u64,
    mappings: u64,
}

impl Generation {
    pub(super) fn read(runtime: &Runtime) -> Result<Self, Error> {
        Ok(Self {
            definitions: runtime.descriptors.generation(),
            mappings: runtime.pool_catalog()?.mapping_generation(),
        })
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
        if let Some(miss) = miss {
            self.misses[miss as usize] += 1;
        }
        if self.uses.is_power_of_two() {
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
                plan.specializations.len(),
                plan.entries
                    .iter()
                    .flatten()
                    .filter(|entry| entry.handle != u32::MAX)
                    .count(),
                plan.entries.iter().map(Vec::len).sum::<usize>(),
                plan.sampler_entries.len(),
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay) fn prepare_native_graphics_images<'a>(
        &mut self,
        runtime: &Runtime,
        sources: impl IntoIterator<Item = &'a n::Source>,
    ) -> Result<(), Error> {
        let mut plans = Vec::new();
        for source in sources {
            let analysis = source.analysis().map_err(|error| {
                Error::Unsupported(format!("native graphics image analysis: {error:?}"))
            })?;
            let mut banks = Banks::new(analysis.program);
            plans.push(self.native_image_plan(runtime, source, &analysis, &mut banks)?);
        }
        let candidates = plans.iter().flat_map(|plan| {
            plan.specializations
                .iter()
                .zip(&plan.entries)
                .filter(|(spec, _)| spec.shape != n::ImageShape::Buffer)
                .flat_map(|(_, entries)| entries.iter())
                .filter_map(|entry| entry.attached.map(|a| a.serial.value()))
        });
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = self.prepare_texture_source_visibility(runtime, candidates);
        self.preparing_image_consumer = previous;
        result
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
        if analysis.images.is_empty() || self.images.texture_pool.is_none() {
            return Ok(Arc::new(Plan::default()));
        }
        // These words are resolved afresh from authoritative queued inputs.
        // GPU-owned words remain opaque, not later CPU-value guesses.
        let words = self.native_image_handle_words(runtime, source, analysis, banks)?;
        let generation = Generation::read(runtime)?;
        let key = Key::new(self, source, words);
        let mut miss = Miss::Cold;
        if let Some((plan, validated, admissions)) = self.native_image_plans.get(&key) {
            let definitions = validated.definitions != generation.definitions;
            let mappings = validated.mappings != generation.mappings;
            self.native_image_plans.definition_checks += u64::from(definitions);
            self.native_image_plans.mapping_checks += u64::from(mappings);
            miss = match plan.dependencies.changed(runtime, definitions, mappings)? {
                Some(dependencies::Changed::Definitions) => Miss::Definitions,
                Some(dependencies::Changed::Mappings) => Miss::Mappings,
                None if !plan.dependencies.validate(runtime)? => Miss::Null,
                None if Generation::read(runtime)? != generation => Miss::Race,
                None => {
                    self.native_image_plans
                        .entries
                        .get_mut(&key)
                        .unwrap()
                        .validated = generation;
                    self.native_image_plans.outside_changes_reused +=
                        u64::from(definitions || mappings);
                    self.native_image_plans.record(None, &plan);
                    if protect {
                        diagnostics::record(source.identity(), &admissions);
                        self.protect_image_plan(&plan);
                    }
                    return Ok(plan);
                }
            };
        }
        let (mut plan, admissions) =
            self.build_native_image_plan(runtime, analysis, key.words())?;
        let sampled_capacity = self
            .gpu
            .native_sampled_capacity_limit(analysis.program.stage != n::Stage::Compute);
        plan.abi = plan.generic_sampled_d2(analysis, key.words(), sampled_capacity);
        let admissions: Arc<[diagnostics::Admission]> = admissions.into();
        plan.finish(runtime, analysis.program.stage, sampled_capacity)?;
        let plan = Arc::new(plan);
        // Frontend publications can proceed while the renderer is lent. Never
        // memoize a construction that straddled a definition or mapping change.
        if Generation::read(runtime)? == generation {
            self.native_image_plans.insert(
                key,
                Arc::clone(&plan),
                generation,
                Arc::clone(&admissions),
            );
        } else {
            self.native_image_plans.raced_builds += 1;
        }
        self.native_image_plans.record(Some(miss), &plan);
        if protect {
            diagnostics::record(source.identity(), &admissions);
            self.protect_image_plan(&plan);
        }
        Ok(plan)
    }

    fn protect_image_plan(&mut self, plan: &Plan) {
        // Retain whole-stage protection on both hits and misses, before the
        // first view can perform residency/eviction or ownership transitions.
        for entry in plan.entries.iter().flatten() {
            if let Some(attached) = entry.attached {
                self.protect_texture(attached.serial.value());
            }
        }
    }
}
