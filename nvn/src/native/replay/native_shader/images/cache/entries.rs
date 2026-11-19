//! Small bounded LRU. Lookups hash the words once; eviction touches one slot.
use super::{Entry, Key};
use crate::native::fast_map::FastMap;
use std::sync::Arc;

const LIMIT: usize = 2048;

struct Slot {
    key: Arc<Key>,
    entry: Entry,
    older: Option<usize>,
    newer: Option<usize>,
}

#[derive(Default)]
pub(super) struct Entries {
    index: FastMap<Arc<Key>, usize>,
    slots: Vec<Slot>,
    oldest: Option<usize>,
    newest: Option<usize>,
}

impl Entries {
    pub(super) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&Key, &Entry)> {
        self.slots
            .iter()
            .map(|slot| (slot.key.as_ref(), &slot.entry))
    }

    pub(super) fn get(&mut self, key: &Key) -> Option<(usize, &Entry)> {
        let &id = self.index.get(key)?;
        if self.newest != Some(id) {
            self.unlink(id);
            self.link_newest(id);
        }
        Some((id, &self.slots[id].entry))
    }

    pub(super) fn entry_mut(&mut self, id: usize) -> &mut Entry {
        &mut self.slots[id].entry
    }

    pub(super) fn insert(
        &mut self,
        key: Key,
        entry: Entry,
        prior: Option<usize>,
    ) -> Option<(Arc<Key>, Entry)> {
        if let Some(id) = prior {
            // The lookup already promoted this exact key. Only its proof and
            // plan change; preserve the allocation held in the index.
            debug_assert_eq!(self.newest, Some(id));
            debug_assert!(self.slots[id].key.as_ref() == &key);
            self.slots[id].entry = entry;
            return None;
        }
        let key = Arc::new(key);
        let slot = Slot {
            key: key.clone(),
            entry,
            older: None,
            newer: None,
        };
        let (id, evicted) = if self.slots.len() < LIMIT {
            let id = self.slots.len();
            self.slots.push(slot);
            (id, None)
        } else {
            let id = self
                .oldest
                .expect("full image plan cache has an oldest slot");
            self.unlink(id);
            let old = std::mem::replace(&mut self.slots[id], slot);
            self.index.remove(old.key.as_ref());
            (id, Some((old.key, old.entry)))
        };
        self.index.insert(key, id);
        self.link_newest(id);
        evicted
    }

    fn unlink(&mut self, id: usize) {
        let Slot { older, newer, .. } = self.slots[id];
        if let Some(older) = older {
            self.slots[older].newer = newer;
        } else {
            self.oldest = newer;
        }
        if let Some(newer) = newer {
            self.slots[newer].older = older;
        } else {
            self.newest = older;
        }
    }

    fn link_newest(&mut self, id: usize) {
        self.slots[id].older = self.newest;
        self.slots[id].newer = None;
        if let Some(newest) = self.newest {
            self.slots[newest].newer = Some(id);
        } else {
            self.oldest = Some(id);
        }
        self.newest = Some(id);
    }
}
