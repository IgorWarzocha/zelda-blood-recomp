//! Semantic texture owners, independent of Vulkan's physical-use retirement.
use crate::record::Body;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub(crate) struct Owners(Arc<Mutex<State>>);
#[derive(Debug, Default)]
struct State {
    counts: HashMap<u64, usize>,
    candidates: HashSet<u64>,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Leases(Option<Arc<Lease>>);
#[derive(Debug)]
struct Lease {
    owners: Owners,
    ids: Vec<u64>,
}

impl Owners {
    pub(crate) fn lease(&self, ids: impl IntoIterator<Item = u64>) -> Leases {
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Leases::default();
        }
        let mut state = self.0.lock().expect("texture ownership poisoned");
        for &id in &ids {
            let count = state.counts.entry(id).or_default();
            *count = count.checked_add(1).expect("texture owner count exhausted");
            state.candidates.remove(&id);
        }
        drop(state);
        Leases(Some(Arc::new(Lease {
            owners: self.clone(),
            ids,
        })))
    }
    pub(crate) fn records(&self, records: &[Body]) -> Leases {
        let mut ids = HashSet::new();
        crate::recording::texture_references(records, &mut ids);
        self.lease(ids)
    }
    pub(crate) fn take_candidates(&self) -> Vec<u64> {
        let mut state = self.0.lock().expect("texture ownership poisoned");
        let candidates = std::mem::take(&mut state.candidates);
        candidates
            .into_iter()
            .filter(|id| !state.counts.contains_key(id))
            .collect()
    }
}
impl Leases {
    pub(crate) fn ids(&self) -> &[u64] {
        self.0.as_ref().map_or(&[], |lease| lease.ids.as_slice())
    }
    pub(crate) fn extend_records(&mut self, owners: &Owners, records: &[Body]) {
        let mut added = HashSet::new();
        crate::recording::texture_references(records, &mut added);
        if added.iter().all(|id| self.ids().binary_search(id).is_ok()) {
            return;
        }
        *self = owners.lease(self.ids().iter().copied().chain(added));
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.owners.0.lock().expect("texture ownership poisoned");
        for &id in &self.ids {
            let count = state.counts.get_mut(&id).expect("missing texture owner");
            *count = count.checked_sub(1).expect("texture owner underflow");
            if *count == 0 {
                state.counts.remove(&id);
                state.candidates.insert(id);
            }
        }
    }
}
