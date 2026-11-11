//! Current actual descriptor definitions, keyed by mapping and registration epoch.
use super::*;

#[derive(Default)]
pub(in crate::native::replay) struct Directories {
    epoch: u64,
    entries: std::collections::HashMap<(u64, u32, u64), Arc<Vec<(u32, Value)>>>,
}

impl Directories {
    pub(super) fn resolve(
        &mut self,
        runtime: &Runtime,
        pool: DescriptorPoolRef,
    ) -> Result<Arc<Vec<(u32, Value)>>, Error> {
        if pool.count == 0 {
            return Ok(Arc::new(Vec::new()));
        }
        let epoch = runtime
            .descriptor_epoch
            .load(std::sync::atomic::Ordering::Acquire);
        if self.epoch != epoch {
            self.entries.clear();
            self.epoch = epoch;
        }
        let generation = runtime.gpu_pool(pool.addr.value())?.generation;
        let key = (pool.addr.value(), pool.count, generation);
        if let Some(entries) = self.entries.get(&key) {
            return Ok(Arc::clone(entries));
        }
        let entries = Arc::new(runtime.descriptor_directory(pool)?);
        // Keep only a bounded set of current pool mappings. This drops CPU
        // metadata, never an in-flight Vulkan descriptor or texture owner.
        if self.entries.len() >= 32 {
            self.entries.clear();
        }
        self.entries.insert(key, Arc::clone(&entries));
        Ok(entries)
    }
}
