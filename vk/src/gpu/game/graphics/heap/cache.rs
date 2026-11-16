//! Bounded exact snapshot reuse; target resource contents are never cached here.
use super::{Bound, key::Key};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;

struct Entry {
    bound: Bound,
    referenced: bool,
    bytes: u64,
}

#[derive(Default)]
pub(in crate::gpu::game::graphics) struct Cache {
    entries: HashMap<Arc<Key>, Entry>,
    order: VecDeque<Arc<Key>>,
    bytes: u64,
    requests: u64,
    hits: u64,
    evictions: u64,
}

impl Cache {
    pub(super) fn get(&mut self, key: &Key) -> Option<Bound> {
        self.requests += 1;
        let bound = if let Some(entry) = self.entries.get_mut(key) {
            self.hits += 1;
            entry.referenced = true;
            Some(entry.bound.clone())
        } else {
            None
        };
        if self.requests.is_power_of_two() || self.requests % 65536 == 0 {
            eprintln!(
                "vk.heap snapshot reuse requests={} hits={} builds={} retained_entries={} retained_bytes={} evictions={}; exact resolved resource incarnations/layout, current command roots and fault tickets unchanged",
                self.requests,
                self.hits,
                self.requests - self.hits,
                self.entries.len(),
                self.bytes,
                self.evictions
            );
        }
        bound
    }

    pub(super) fn insert(&mut self, key: Key, bound: Bound) {
        let bytes = bound.storage.bytes + key.retained_bytes() as u64;
        if bytes > MAX_BYTES {
            return;
        }
        if let Some((prior_key, prior)) = self.entries.remove_entry(&key) {
            self.order.retain(|key| !Arc::ptr_eq(key, &prior_key));
            self.bytes -= prior.bytes;
        }
        while self.bytes + bytes > MAX_BYTES || self.entries.len() >= MAX_ENTRIES {
            let Some(key) = self.order.pop_front() else {
                break;
            };
            if let Some(entry) = self.entries.get_mut(key.as_ref()) {
                if entry.referenced {
                    // Revisit only under capacity pressure. Hits do not need
                    // another semantic key lookup or recency-tree mutation.
                    entry.referenced = false;
                    self.order.push_back(key);
                    continue;
                }
            }
            if let Some(entry) = self.entries.remove(key.as_ref()) {
                self.bytes -= entry.bytes;
                self.evictions += 1;
            }
        }
        let key = Arc::new(key);
        self.order.push_back(key.clone());
        self.entries.insert(
            key,
            Entry {
                bound,
                referenced: true,
                bytes,
            },
        );
        self.bytes += bytes;
    }

    pub(in crate::gpu::game::graphics) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }
}
