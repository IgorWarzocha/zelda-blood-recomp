//! Published definitions are immutable. Readers retain only the definition
//! they use, never a producer lock or a copy of the complete catalog.
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, RwLock};
mod epochs;
use epochs::TrackedKey;

struct Definitions<K, V> {
    entries: HashMap<K, Arc<V>>,
    generation: u64,
    mutations: epochs::Epochs,
}

impl<K, V> Definitions<K, V> {
    fn changed(&mut self) {
        self.generation = self
            .generation
            .checked_add(1)
            .expect("NVN definition generation exhausted");
    }
}

pub(super) struct Catalog<K, V>(Arc<RwLock<Definitions<K, V>>>);
impl<K, V> Clone for Catalog<K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<K, V> Default for Catalog<K, V> {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(Definitions {
            entries: HashMap::new(),
            generation: 0,
            mutations: Default::default(),
        })))
    }
}
impl<K: Eq + Hash + Clone + TrackedKey, V> Catalog<K, V> {
    pub(super) fn range_version(&self, ranges: &[(u64, u64, u64)]) -> u64 {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .mutations
            .version(ranges)
    }
    /// Mutation and generation publication share the same lock, including
    /// removal. An external counter advanced before insertion cannot prove
    /// that a reader has seen the definition it announces.
    pub(super) fn generation(&self) -> u64 {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .generation
    }
    pub(super) fn get(&self, key: &K) -> Option<Arc<V>> {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .entries
            .get(key)
            .cloned()
    }
    pub(super) fn contains_key(&self, key: &K) -> bool {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .entries
            .contains_key(key)
    }
    pub(super) fn insert(&mut self, key: K, value: V) {
        self.insert_with_equivalence(key, value, |_, _| false);
    }
    /// Always publish the new immutable definition and provenance. Only an
    /// equal immediate predecessor may retain the semantic point stamp;
    /// removals and intervening unequal values remain observable mutations.
    pub(super) fn insert_with_equivalence(
        &mut self,
        key: K,
        value: V,
        equivalent: impl FnOnce(&V, &V) -> bool,
    ) -> bool {
        let mut definitions = self.0.write().expect("NVN definition catalog poisoned");
        let unchanged = definitions
            .entries
            .get(&key)
            .is_some_and(|old| equivalent(old, &value));
        definitions.changed();
        if !unchanged {
            let (domain, point) = key.location();
            let generation = definitions.generation;
            definitions.mutations.write(domain, point, generation);
        }
        definitions.entries.insert(key, Arc::new(value));
        unchanged
    }
    pub(super) fn remove(&mut self, key: &K) {
        let mut definitions = self.0.write().expect("NVN definition catalog poisoned");
        if definitions.entries.remove(key).is_some() {
            definitions.changed();
            let (domain, point) = key.location();
            let generation = definitions.generation;
            definitions.mutations.write(domain, point, generation);
        }
    }
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        let mut definitions = self.0.write().expect("NVN definition catalog poisoned");
        let before = definitions.entries.len();
        let mut removed = Vec::new();
        definitions.entries.retain(|key, value| {
            let retain = keep(key, value);
            if !retain {
                removed.push(key.location());
            }
            retain
        });
        if definitions.entries.len() != before {
            definitions.changed();
            let generation = definitions.generation;
            for (domain, point) in removed {
                definitions.mutations.write(domain, point, generation);
            }
        }
    }
    pub(super) fn keys(&self) -> std::vec::IntoIter<K> {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .entries
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
    }
    pub(super) fn iter(&self) -> std::vec::IntoIter<(K, Arc<V>)> {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .entries
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>()
            .into_iter()
    }
    pub(super) fn for_each(&self, mut visit: impl FnMut(&K, &V)) {
        for (key, value) in self
            .0
            .read()
            .expect("NVN definition catalog poisoned")
            .entries
            .iter()
        {
            visit(key, value);
        }
    }
    pub(super) fn len(&self) -> usize {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .entries
            .len()
    }
}
