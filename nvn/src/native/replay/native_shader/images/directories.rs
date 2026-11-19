//! Cache immutable definitions. A live counter dependency is never a cache hit.
use super::*;
use crate::native::DeviceSession;
use crate::native::virtual_pool::Span as PoolSpan;

struct Directory {
    mapping_generation: u64,
    spans: Arc<[PoolSpan]>,
    definitions: (u64, u64),
    entries: Arc<Vec<(u32, Value)>>,
    used: u64,
}

#[derive(Default)]
pub(in crate::native::replay) struct Directories {
    entries: std::collections::HashMap<(u64, u32), Directory>,
    uses: u64,
    mapped_hits: u64,
    definition_hits: u64,
    ranged_hits: u64,
}

impl Directories {
    pub(super) fn resolve(
        &mut self,
        runtime: &DeviceSession,
        pool: DescriptorPoolRef,
        dependencies: &mut dependencies::Dependencies,
    ) -> Result<Arc<Vec<(u32, Value)>>, Error> {
        if pool.count == 0 {
            return Ok(Arc::new(Vec::new()));
        }
        let address = pool.addr.value();
        let key = (address, pool.count);
        let size = u64::from(pool.count) * 32;
        let catalog = runtime.pool_catalog()?;
        let generation = catalog.mapping_generation();
        let old = self
            .entries
            .get_mut(&key)
            .filter(|d| d.mapping_generation == generation);
        let spans = if let Some(old) = old.as_ref() {
            old.spans.clone()
        } else {
            // A changed catalogue can retire backing without changing the
            // starting wrapper. Resolve every physical span under this loan.
            Arc::from(catalog.spans(address, size).map_err(|error| {
                error.context(format!("resolve GPU range {address:#x}+{size:#x}"))
            })?)
        };
        drop(catalog);
        runtime.counter_span_dependency(&spans)?;
        dependencies.spans.extend_from_slice(&spans);
        dependencies.mapping(address, size);
        let (definitions, version, built) = runtime
            .shared
            .descriptors
            .directory(&spans, old.as_ref().map(|d| d.definitions))?;
        self.uses += 1;
        self.mapped_hits += u64::from(old.is_some());
        let entries = if let Some(values) = built {
            let entries = Arc::new(values);
            if self.entries.len() >= 32
                && !self.entries.contains_key(&key)
                && let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, d)| d.used)
                    .map(|(k, _)| *k)
            {
                self.entries.remove(&oldest);
            }
            self.entries.insert(
                key,
                Directory {
                    mapping_generation: generation,
                    spans,
                    definitions: (definitions, version),
                    entries: entries.clone(),
                    used: self.uses,
                },
            );
            entries
        } else {
            let old = old.expect("directory reuse needs its original mapped spans");
            self.definition_hits += u64::from(old.definitions.0 == definitions);
            self.ranged_hits += u64::from(old.definitions.0 != definitions);
            old.definitions = (definitions, version);
            old.used = self.uses;
            old.entries.clone()
        };
        if self.uses.is_power_of_two() {
            eprintln!(
                "nvn: descriptor directory uses={} reused_mapping={} unchanged_definitions={} unchanged_range={} indexed_builds={}",
                self.uses,
                self.mapped_hits,
                self.definition_hits,
                self.ranged_hits,
                self.uses - self.definition_hits - self.ranged_hits
            );
        }
        Ok(entries)
    }
}
