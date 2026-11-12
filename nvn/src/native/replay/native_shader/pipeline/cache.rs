//! One executable cache with bounded, exactly keyed queue-state variants.
use super::*;
use crate::native::Error;
use std::collections::HashMap;

const PER_BASE: usize = 8;
const BASES: usize = 512;
const VARIANTS: usize = 1024;

#[derive(Default)]
pub(in crate::native::replay) struct Pipelines {
    pub(super) compiler: Option<vk::NativeComputePreparationSession<super::variants::Job>>,
    pub(super) pending: HashMap<u64, Key>,
    pub(super) entries: HashMap<Key, u64>,
    variants: HashMap<Key, Vec<Arc<[vk::NativeStageSpecialization]>>>,
    retained: usize,
    requests: u64,
    hits: u64,
    fallback: u64,
}

impl Pipelines {
    pub(in crate::native::replay) fn get(&self, key: &Key) -> Option<&u64> {
        self.entries.get(key)
    }
    pub(in crate::native::replay) fn insert(&mut self, key: Key, id: u64) -> Option<u64> {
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
            eprintln!("nvn: EXPERIMENT native queued-state specialization enabled={enabled} variants_per_base={PER_BASE} bases={BASES} variants={VARIANTS}; exact metadata keys, live addresses/faults, visible generic fallback");
            Ok(enabled)
        }).as_ref().map_err(|error| Error::Unsupported(error.clone()))?;
        if !enabled {
            return Ok(Arc::from([]));
        }
        self.requests = self.requests.saturating_add(1);
        if let Some(variants) = self.variants.get(base) {
            if let Some(existing) = variants.iter().find(|existing| **existing == state) {
                self.hits = self.hits.saturating_add(1);
                if self.requests.is_power_of_two() {
                    self.report();
                }
                return Ok(existing.clone());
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
            return Ok(Arc::from([]));
        }
        self.variants
            .entry(base.clone())
            .or_default()
            .push(state.clone());
        self.retained += 1;
        if self.requests.is_power_of_two() {
            self.report();
        }
        Ok(state)
    }

    fn report(&self) {
        eprintln!(
            "nvn: native queued-state requests={} reused={} retained_variants={} retained_bases={} generic_fallback={}; flags/reference/CB extents/directory counts only, no guest data or GPU addresses",
            self.requests,
            self.hits,
            self.retained,
            self.variants.len(),
            self.fallback
        );
    }
}
