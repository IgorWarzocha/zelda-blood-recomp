//! Bounded diagnostic mapping values, never content or admission authority.
use crate::native::virtual_pool::{PoolInfo, Pools, Span};
use std::collections::HashMap;

type Mapping = Option<(PoolInfo, Option<Span>)>;

#[derive(Default)]
pub(in crate::native::replay) struct Mappings {
    generation: Option<u64>,
    entries: HashMap<u64, Mapping>,
    requests: u64,
    reused: u64,
}

impl Mappings {
    pub(super) fn lookup(&mut self, catalog: &Pools, address: u64) -> Mapping {
        let generation = catalog.mapping_generation();
        if self.generation != Some(generation) {
            self.entries.clear();
            self.generation = Some(generation);
        }
        self.requests = self.requests.saturating_add(1);
        let mapping = if let Some(mapping) = self.entries.get(&address).copied() {
            self.reused = self.reused.saturating_add(1);
            mapping
        } else {
            // A failed allocation lookup differs from an allocation with no
            // first extent. Both observations are exact only at this generation.
            let mapping = catalog.contiguous_with_pool(address).ok();
            if self.entries.len() == 4096 {
                self.entries.clear();
            }
            self.entries.insert(address, mapping);
            mapping
        };
        if self.requests.is_power_of_two() {
            eprintln!(
                "nvn: native fault mapping facts requests={} reused={} entries={}; exact-address mapping metadata only, provenance and GPU verdicts remain fresh",
                self.requests,
                self.reused,
                self.entries.len(),
            );
        }
        mapping
    }
}
