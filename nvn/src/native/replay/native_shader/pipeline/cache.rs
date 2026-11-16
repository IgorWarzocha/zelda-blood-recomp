//! One executable cache with bounded, exactly keyed queue-state variants.
use super::*;
use crate::native::Error;
use crate::native::fast_map::FastMap;

const PER_BASE: usize = 8;
const BASES: usize = 512;
const VARIANTS: usize = 1024;
const HOT_REUSES: u32 = 32;

struct Observed {
    values: Arc<[vk::NativeStageSpecialization]>,
    uses: u32,
    declined: bool,
}

#[derive(Default)]
pub(in crate::native::replay) struct Pipelines {
    pub(in crate::native::replay) retained_graphics: std::collections::HashSet<Key>,
    pub(super) required: super::required::Required,
    pub(super) anticipated: super::anticipated::Anticipated,
    pub(super) compiler: Option<vk::NativeComputePreparationSession<super::variants::Job>>,
    pub(super) pending: FastMap<u64, Key>,
    pub(super) entries: FastMap<Key, u64>,
    pub(super) declined: FastMap<Key, vk::Error>,
    variants: FastMap<Key, Vec<Observed>>,
    retained: usize,
    requests: u64,
    hits: u64,
    fallback: u64,
    declined_reuses: u64,
    generic_state: Arc<[vk::NativeStageSpecialization]>,
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        crate::native::lifecycle::event(|| {
            format!(
                "catalog=executor_drop retained_ids={:?}; not physical GPU destruction",
                self.observed_ids()
            )
        });
    }
}

impl Pipelines {
    pub(in crate::native::replay) fn get(&self, key: &Key) -> Option<&u64> {
        self.entries.get(key)
    }
    pub(in crate::native::replay) fn observed_key(&self, id: u64) -> Option<&Key> {
        let mut keys = self
            .entries
            .iter()
            .filter_map(|(key, &value)| (value == id).then_some(key));
        let first = keys.next()?;
        keys.next().is_none().then_some(first)
    }
    pub(in crate::native::replay) fn observed_ids(&self) -> Vec<u64> {
        let mut ids: Vec<_> = self.entries.values().copied().collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
    pub(in crate::native::replay) fn insert(&mut self, key: Key, id: u64) -> Option<u64> {
        crate::native::lifecycle::event(|| format!("pso=owner_insert id={id} key={key:?}"));
        self.entries.insert(key, id)
    }
    pub(in crate::native::replay) fn contains_key(&self, key: &Key) -> bool {
        self.entries.contains_key(key)
    }
    pub(in crate::native::replay) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(in crate::native::replay) fn specialize(
        &mut self,
        base: &Key,
        state: Arc<[vk::NativeStageSpecialization]>,
    ) -> Result<Arc<[vk::NativeStageSpecialization]>, Error> {
        static ENABLED: std::sync::OnceLock<Result<bool, String>> = std::sync::OnceLock::new();
        let enabled = ENABLED.get_or_init(|| {
            let enabled = match std::env::var("ZELDA_NATIVE_STATE_SPECIALIZE") {
                Err(std::env::VarError::NotPresent) => true,
                Ok(value) if value == "1" => true,
                Ok(value) if value == "0" => false,
                _ => return Err("ZELDA_NATIVE_STATE_SPECIALIZE must be 0 or 1".into()),
            };
            eprintln!("nvn: EXPERIMENT native queued-state specialization enabled={enabled} variants_per_base={PER_BASE} bases={BASES} variants={VARIANTS} hot_reuses={HOT_REUSES}; hot cache-only probes, cold variants remain exact generic, no speculative driver compilation");
            Ok(enabled)
        }).as_ref().map_err(|error| Error::Unsupported(error.clone()))?;
        if !enabled {
            return Ok(self.generic_state.clone());
        }
        self.requests = self.requests.saturating_add(1);
        if let Some(variants) = self.variants.get_mut(base) {
            if let Some(existing) = variants
                .iter_mut()
                .find(|existing| existing.values == state)
            {
                existing.uses = existing.uses.saturating_add(1);
                self.declined_reuses += u64::from(existing.declined);
                let value = if !existing.declined && existing.uses >= HOT_REUSES {
                    existing.values.clone()
                } else {
                    self.generic_state.clone()
                };
                self.hits = self.hits.saturating_add(1);
                if self.requests.is_power_of_two() {
                    self.report();
                }
                return Ok(value);
            }
        }
        let reason = if self.retained >= VARIANTS {
            Some("global-variant-budget")
        } else if self.variants.get(base).is_some_and(|v| v.len() >= PER_BASE) {
            Some("base-variant-budget")
        } else if !self.variants.contains_key(base) && self.variants.len() >= BASES {
            Some("base-budget")
        } else {
            None
        };
        if let Some(reason) = reason {
            self.fallback = self.fallback.saturating_add(1);
            if self.fallback.is_power_of_two() {
                eprintln!(
                    "nvn: native queued-state generic fallback={} reason={reason}; original root metadata and guards remain live",
                    self.fallback
                );
            }
            return Ok(self.generic_state.clone());
        }
        self.variants
            .entry(base.clone())
            .or_default()
            .push(Observed {
                values: state,
                uses: 1,
                declined: false,
            });
        self.retained += 1;
        if self.requests.is_power_of_two() {
            self.report();
        }
        Ok(self.generic_state.clone())
    }

    /// A completed cache-only rejection already selected the exact generic
    /// executable for this base and metadata state. Keep that outcome with the
    /// existing observation so each later draw need not rebuild its failed key.
    pub(super) fn observe_declined_variant(&mut self, key: &Key) {
        let state = match key {
            Key::Compute { options, .. } => &options.specialization,
            Key::Graphics(graphics) => &graphics.options.specialization,
        };
        if state.is_empty() {
            return;
        }
        let base = key.clone().with_specialization(self.generic_state.clone());
        if let Some(variants) = self.variants.get_mut(&base)
            && let Some(existing) = variants
                .iter_mut()
                .find(|existing| existing.values.as_ref() == state.as_ref())
        {
            existing.declined = true;
        }
    }

    fn report(&self) {
        eprintln!(
            "nvn: native queued-state requests={} reused={} retained_variants={} retained_bases={} generic_fallback={} retained_decline_reuses={}; flags/reference/CB extents/directory counts only, no guest data or GPU addresses",
            self.requests,
            self.hits,
            self.retained,
            self.variants.len(),
            self.fallback,
            self.declined_reuses,
        );
    }
}
