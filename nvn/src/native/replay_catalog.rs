//! Published definitions are immutable. Readers retain only the definition
//! they use, never a producer lock or a copy of the complete catalog.
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, RwLock};

pub(super) struct Catalog<K, V>(Arc<RwLock<HashMap<K, Arc<V>>>>);
impl<K, V> Clone for Catalog<K, V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<K, V> Default for Catalog<K, V> {
    fn default() -> Self {
        Self(Arc::new(RwLock::new(HashMap::new())))
    }
}
impl<K: Eq + Hash + Clone, V> Catalog<K, V> {
    pub(super) fn get(&self, key: &K) -> Option<Arc<V>> {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .get(key)
            .cloned()
    }
    pub(super) fn contains_key(&self, key: &K) -> bool {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .contains_key(key)
    }
    pub(super) fn insert(&mut self, key: K, value: V) {
        self.0
            .write()
            .expect("NVN definition catalog poisoned")
            .insert(key, Arc::new(value));
    }
    pub(super) fn remove(&mut self, key: &K) {
        self.0
            .write()
            .expect("NVN definition catalog poisoned")
            .remove(key);
    }
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.0
            .write()
            .expect("NVN definition catalog poisoned")
            .retain(|key, value| keep(key, value));
    }
    pub(super) fn keys(&self) -> std::vec::IntoIter<K> {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
    }
    pub(super) fn iter(&self) -> std::vec::IntoIter<(K, Arc<V>)> {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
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
            .iter()
        {
            visit(key, value);
        }
    }
    pub(super) fn len(&self) -> usize {
        self.0
            .read()
            .expect("NVN definition catalog poisoned")
            .len()
    }
}
