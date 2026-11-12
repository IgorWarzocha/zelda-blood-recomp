//! Current actual descriptor definitions, keyed by mapping and registration epoch.
use super::*;

#[derive(Eq, Hash, PartialEq)]
struct Mapping {
    serial: u64,
    pool: u64,
    offset: u64,
    size: u64,
    storage_size: u64,
    cpu_address: Option<u64>,
}

#[derive(Eq, Hash, PartialEq)]
struct Key {
    address: u64,
    count: u32,
    generation: u64,
    mapping: Vec<Mapping>,
}

#[derive(Default)]
pub(in crate::native::replay) struct Directories {
    epoch: u64,
    entries: std::collections::HashMap<Key, Arc<Vec<(u32, Value)>>>,
}

impl Directories {
    pub(super) fn resolve(
        &mut self,
        runtime: &Runtime,
        pool: DescriptorPoolRef,
        dependencies: &mut dependencies::Dependencies,
    ) -> Result<Arc<Vec<(u32, Value)>>, Error> {
        if pool.count == 0 {
            return Ok(Arc::new(Vec::new()));
        }
        // Validate the entire directory once, including on a cache hit. A
        // virtual wrapper's generation alone cannot prove its physical pages
        // still exist, and pending counter writes retain their dependency.
        let size = u64::from(pool.count)
            .checked_mul(32)
            .ok_or(Error::Argument)?;
        let spans = runtime.gpu_spans(pool.addr.value(), size)?;
        runtime.counter_span_dependency(&spans)?;
        dependencies.spans.extend_from_slice(&spans);
        let epoch = runtime.descriptors.generation();
        if self.epoch != epoch {
            self.entries.clear();
            self.epoch = epoch;
        }
        let generation = runtime.gpu_pool(pool.addr.value())?.generation;
        let key = Key {
            address: pool.addr.value(),
            count: pool.count,
            generation,
            mapping: spans
                .iter()
                .map(|span| Mapping {
                    serial: span.serial,
                    pool: span.pool,
                    offset: span.offset,
                    size: span.size,
                    storage_size: span.storage_size,
                    cpu_address: span.cpu_address,
                })
                .collect(),
        };
        if let Some(entries) = self.entries.get(&key) {
            return Ok(Arc::clone(entries));
        }
        let entries = Arc::new(runtime.descriptor_directory_spans(&spans)?);
        // Keep only a bounded set of current pool mappings. This drops CPU
        // metadata, never an in-flight Vulkan descriptor or texture owner.
        if self.entries.len() >= 32 {
            self.entries.clear();
        }
        self.entries.insert(key, Arc::clone(&entries));
        Ok(entries)
    }
}
