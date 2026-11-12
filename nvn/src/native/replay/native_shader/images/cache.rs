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

#[derive(Eq, Hash, PartialEq)]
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

#[derive(Default)]
pub(in crate::native::replay) struct Plans {
    generation: Option<Generation>,
    entries: HashMap<Key, Arc<Plan>>,
    uses: u64,
    hits: u64,
}

impl Plans {
    pub(super) fn synchronize(&mut self, generation: Generation) {
        if self.generation != Some(generation) {
            self.entries.clear();
            self.generation = Some(generation);
        }
    }
    pub(super) fn get(&self, key: &Key) -> Option<Arc<Plan>> {
        self.entries.get(key).cloned()
    }
    pub(super) fn insert(&mut self, key: Key, plan: Arc<Plan>) {
        // Only CPU binding metadata is discarded. Existing physical command
        // users and their fault/publication tickets are not owned here.
        if self.entries.len() >= 128 {
            self.entries.clear();
        }
        self.entries.insert(key, plan);
    }
    fn record(&mut self, reused: bool, plan: &Plan) {
        self.uses = self.uses.saturating_add(1);
        self.hits = self.hits.saturating_add(u64::from(reused));
        if self.uses.is_power_of_two() {
            eprintln!(
                "nvn: EXPERIMENT generation-keyed image/sampler plans uses={} reused={} rebuilt={} cached={} latest_groups={} latest_images={} latest_samplers={}; immutable structure only, live queued handles/counter/null-byte/resource admission retained",
                self.uses,
                self.hits,
                self.uses - self.hits,
                self.entries.len(),
                plan.specializations.len(),
                plan.entries.iter().map(Vec::len).sum::<usize>(),
                plan.sampler_entries.len(),
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay::native_shader) fn native_image_plan(
        &mut self,
        runtime: &Runtime,
        source: &n::Source,
        analysis: &n::Analysis,
    ) -> Result<Arc<Plan>, Error> {
        if analysis.images.is_empty() || self.images.texture_pool.is_none() {
            return Ok(Arc::new(Plan::default()));
        }
        // These words are resolved afresh from authoritative queued inputs.
        // GPU-owned words remain opaque, not later CPU-value guesses.
        let words = self.native_image_handle_words(runtime, source, analysis)?;
        let generation = Generation::read(runtime)?;
        self.native_image_plans.synchronize(generation);
        let key = Key::new(self, source, words);
        if let Some(plan) = self.native_image_plans.get(&key)
            && plan.dependencies.validate(runtime)?
            && Generation::read(runtime)? == generation
        {
            self.native_image_plans.record(true, &plan);
            self.protect_image_plan(&plan);
            return Ok(plan);
        }
        let mut plan = self.build_native_image_plan(runtime, analysis, key.words())?;
        plan.finish();
        let plan = Arc::new(plan);
        // Frontend publications can proceed while the renderer is lent. Never
        // memoize a construction that straddled a definition or mapping change.
        if Generation::read(runtime)? == generation {
            self.native_image_plans.insert(key, Arc::clone(&plan));
        }
        self.native_image_plans.record(false, &plan);
        self.protect_image_plan(&plan);
        Ok(plan)
    }

    fn protect_image_plan(&mut self, plan: &Plan) {
        // Retain whole-stage protection on both hits and misses, before the
        // first view can perform residency/eviction or ownership transitions.
        for (_, attached) in plan.entries.iter().flatten() {
            if let Some(attached) = attached {
                self.protect_texture(attached.serial.value());
            }
        }
    }
}
