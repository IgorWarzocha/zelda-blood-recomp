//! Native product lookup, cold construction and retention at its device owner.
use super::*;

impl Shard {
    fn candidate(
        &mut self,
        key: u64,
        admission: &Admission<'_>,
        retired: &mut Vec<Entry>,
    ) -> Option<&Entry> {
        let entry = self.rows.get(&key)?;
        if !entry.watch.is_live() {
            retired.extend(self.remove(key));
            return None;
        }
        admission
            .matches(&entry.value)
            .then(|| self.rows.get(&key).unwrap())
    }
}

impl Cache {
    pub(in crate::execute::plan) fn binding(
        &self,
        key: u64,
        admission: Admission<'_>,
    ) -> Result<Arc<Ready>, Error> {
        let Admission {
            pipeline,
            packet,
            action,
            ..
        } = admission;
        let shard = &self.shards[(key % SHARDS as u64) as usize];
        let mut stale = Vec::new();
        let mut state = shard
            .lock()
            .map_err(|_| Error::Invalid("launch working set poisoned"))?;
        if let Some(entry) = state.candidate(key, &admission, &mut stale) {
            let hit = entry.value.clone();
            state.touch(key, self.tick());
            drop(state);
            drop(stale);
            return hit.lend();
        }
        // Native allocation/descriptor work never holds the hash shard.
        drop(state);
        drop(stale);
        let result = Binding::build(pipeline, packet, action, || admission.local())?;
        let mut retired = Vec::new();
        let mut state = shard.lock().unwrap();
        if let Some(entry) = state.candidate(key, &admission, &mut retired) {
            let hit = entry.value.clone();
            state.touch(key, self.tick());
            drop(state);
            drop(retired);
            return hit.lend();
        }
        if let Some(entry) = state.rows.get(&key) {
            if !entry.value.expired_storage() {
                return Ok(result);
            }
            retired.extend(state.remove(key));
        }
        let host = result.product.bytes();
        let heap = 0u64;
        let host_limit = self.host_limit() / SHARDS;
        if host > host_limit {
            return Ok(result);
        }
        if state.host > host_limit {
            return Ok(result);
        }
        let mut watch = lifetime::Watch::default();
        for image in result.images.iter() {
            watch.image_identity(&image.surface);
        }
        let retains_backing = result.product.set_backing();
        if retains_backing {
            for img in &packet.storage_images {
                watch.image(img.view.surface());
            }
        }
        // Include conservative bucket slack and recency nodes, not just the
        // value stored in the shard's hash table.
        let word = std::mem::size_of::<usize>();
        let needs_backing = watch.footprints().next().is_some();
        let watch_bytes = if needs_backing {
            watch.len() * (6 * word + std::mem::size_of::<lifetime::Lease>())
        } else {
            watch.len() * std::mem::size_of::<Arc<AtomicBool>>()
        };
        let host = host + 2 * std::mem::size_of::<Entry>() + 12 * word + watch_bytes;
        if host > host_limit {
            return Ok(result);
        }
        while state.host + host > host_limit || state.heap + heap > HEAP_LIMIT {
            let &(_, victim) = state.order.first().unwrap();
            state.evict(victim, &mut retired);
        }
        let backing = if needs_backing {
            let Some(backing) = self.reclaim_backing(key, &mut state, &mut watch, &mut retired)
            else {
                drop(state);
                drop(retired);
                return Ok(result);
            };
            Some(backing)
        } else {
            None
        };
        let installed = self.tick();
        let watch = if backing.is_some() {
            let weak = Arc::downgrade(shard);
            let revoke: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Some(shard) = weak.upgrade() {
                    let entry = {
                        let mut shard = shard.lock().unwrap();
                        if shard
                            .rows
                            .get(&key)
                            .is_some_and(|entry| entry.installed == installed)
                        {
                            shard.remove(key)
                        } else {
                            None
                        }
                    };
                    drop(entry);
                }
            });
            let Some(links) = watch.register(&revoke) else {
                drop(state);
                drop(retired);
                return Ok(result);
            };
            WatchGuard::Legacy {
                _links: links,
                _revoke: revoke,
            }
        } else {
            let Some(flags) = watch.register_flags() else {
                drop(state);
                drop(retired);
                return Ok(result);
            };
            WatchGuard::Flags(flags)
        };
        let use_clock = self.tick();
        state.host += host;
        state.heap += heap;
        state.order.insert((use_clock, key));
        if backing.is_some() {
            state.backing_order.insert((use_clock, key));
        }
        state.rows.insert(
            key,
            Entry {
                value: result.product.clone(),
                installed,
                use_clock,
                host,
                heap,
                watch,
                _backing: backing,
            },
        );
        drop(state);
        drop(retired);
        Ok(result)
    }
}
