//! Exact live address-arbiter membership; ordering stays with guest priority/seq.
use crate::ThreadId;
use std::collections::HashMap;

#[derive(Debug)]
struct Bucket {
    first: ThreadId,
    rest: Vec<ThreadId>,
}

#[derive(Debug, Default)]
pub(crate) struct AddressQueue(HashMap<u64, Bucket>);

impl AddressQueue {
    pub fn insert(&mut self, address: u64, id: ThreadId) {
        match self.0.entry(address) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Bucket {
                    first: id,
                    rest: Vec::new(),
                });
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let bucket = entry.get_mut();
                assert!(bucket.first != id && !bucket.rest.contains(&id));
                bucket.rest.push(id);
            }
        }
    }

    pub fn remove(&mut self, address: u64, id: ThreadId) {
        let mut entry = match self.0.entry(address) {
            std::collections::hash_map::Entry::Occupied(entry) => entry,
            std::collections::hash_map::Entry::Vacant(_) => panic!("missing address waiter"),
        };
        let bucket = entry.get_mut();
        if bucket.first == id {
            if let Some(next) = bucket.rest.pop() {
                bucket.first = next;
            } else {
                entry.remove();
            }
        } else {
            let index = bucket
                .rest
                .iter()
                .position(|&other| other == id)
                .expect("missing address waiter in bucket");
            bucket.rest.swap_remove(index);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.keys().copied()
    }

    pub fn len(&self, address: u64) -> usize {
        self.0
            .get(&address)
            .map_or(0, |bucket| 1 + bucket.rest.len())
    }

    pub fn ids(&self, address: u64) -> impl Iterator<Item = ThreadId> + '_ {
        self.0
            .get(&address)
            .into_iter()
            .flat_map(|bucket| std::iter::once(bucket.first).chain(bucket.rest.iter().copied()))
    }
}
