//! Bounded exact snapshot reuse; target resource contents are never cached here.
use super::{Bound, key::Key};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;

struct Entry {
    bound: Bound,
    age: u64,
    bytes: u64,
}

#[derive(Default)]
pub(in crate::gpu::game::graphics) struct Cache {
    entries: HashMap<Arc<Key>, Entry>,
    order: BTreeMap<u64, Arc<Key>>,
    next_age: u64,
    bytes: u64,
    requests: u64,
    hits: u64,
    evictions: u64,
}

impl Cache {
    fn age(&mut self) -> u64 {
        self.next_age = self
            .next_age
            .checked_add(1)
            .expect("descriptor cache age exhausted");
        self.next_age
    }

    pub(super) fn get(&mut self, key: &Key) -> Option<Bound> {
        self.requests += 1;
        let found = self
            .entries
            .get_key_value(key)
            .map(|(key, entry)| (key.clone(), entry.bound.clone(), entry.age));
        let bound = found.map(|(key, bound, prior)| {
            self.hits += 1;
            self.order.remove(&prior);
            let age = self.age();
            self.entries.get_mut(key.as_ref()).unwrap().age = age;
            self.order.insert(age, key);
            bound
        });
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
        if let Some(prior) = self.entries.remove(&key) {
            self.order.remove(&prior.age);
            self.bytes -= prior.bytes;
        }
        while self.bytes + bytes > MAX_BYTES || self.entries.len() >= MAX_ENTRIES {
            let Some((_, key)) = self.order.pop_first() else {
                break;
            };
            if let Some(entry) = self.entries.remove(key.as_ref()) {
                self.bytes -= entry.bytes;
                self.evictions += 1;
            }
        }
        let key = Arc::new(key);
        let age = self.age();
        self.order.insert(age, key.clone());
        self.entries.insert(key, Entry { bound, age, bytes });
        self.bytes += bytes;
    }

    pub(in crate::gpu::game::graphics) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.bytes = 0;
    }
}
