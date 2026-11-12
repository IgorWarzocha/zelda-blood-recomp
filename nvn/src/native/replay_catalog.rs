//! Published definitions are immutable. Readers retain only the definition
//! they use, never a producer lock or a copy of the complete catalog.
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, RwLock};

struct Definitions<K, V> {
    entries: HashMap<K, Arc<V>>,
    generation: u64,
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
        })))
    }
}
impl<K: Eq + Hash + Clone, V> Catalog<K, V> {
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
        let mut definitions = self.0.write().expect("NVN definition catalog poisoned");
        definitions.changed();
        definitions.entries.insert(key, Arc::new(value));
    }
    pub(super) fn remove(&mut self, key: &K) {
        let mut definitions = self.0.write().expect("NVN definition catalog poisoned");
        if definitions.entries.remove(key).is_some() {
            definitions.changed();
        }
    }
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        let mut definitions = self.0.write().expect("NVN definition catalog poisoned");
        let before = definitions.entries.len();
        definitions.entries.retain(|key, value| keep(key, value));
        if definitions.entries.len() != before {
            definitions.changed();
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
