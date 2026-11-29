//! Snapshots share ordered pages; only a changed page copies its values.
use std::{collections::BTreeMap, sync::Arc};

const MAX: usize = 128;
const MIN: usize = MAX / 4;

pub(super) struct Pages<V> {
    pages: Vec<(u64, Arc<Page<V>>)>,
    len: usize,
}

#[derive(Clone)]
struct Page<V>(BTreeMap<u64, V>);

impl<V> std::ops::Deref for Page<V> {
    type Target = BTreeMap<u64, V>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<V> Default for Pages<V> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}

impl<V> Clone for Pages<V> {
    fn clone(&self) -> Self {
        Self {
            pages: self.pages.clone(),
            len: self.len,
        }
    }
}

impl<V> Pages<V> {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    // Anchors are partition lower bounds; deleting a first row leaves its
    // boundary in place until that page is empty or joins its neighbour.
    fn index(&self, key: u64) -> Option<usize> {
        self.pages
            .partition_point(|(first, _)| *first <= key)
            .checked_sub(1)
    }

    pub(super) fn get(&self, key: &u64) -> Option<&V> {
        self.pages.get(self.index(*key)?)?.1.get(key)
    }

    pub(super) fn contains_key(&self, key: &u64) -> bool {
        self.get(key).is_some()
    }

    pub(super) fn iter(&self) -> impl DoubleEndedIterator<Item = (&u64, &V)> {
        self.pages.iter().flat_map(|(_, page)| page.iter())
    }

    pub(super) fn range(
        &self,
        first: u64,
        last: u64,
    ) -> impl DoubleEndedIterator<Item = (&u64, &V)> {
        let end = self.pages.partition_point(|(key, _)| *key <= last);
        let start = self.index(first).unwrap_or(0).min(end);
        self.pages[start..end]
            .iter()
            .flat_map(move |(_, page)| page.range(first..=last))
    }
}

impl<V: Clone> Pages<V> {
    fn writable(page: &mut Arc<Page<V>>) -> &mut BTreeMap<u64, V> {
        &mut Arc::make_mut(page).0
    }

    pub(super) fn insert(&mut self, key: u64, value: V) -> Option<V> {
        if self.pages.is_empty() {
            self.pages
                .push((key, Arc::new(Page(BTreeMap::from([(key, value)])))));
            self.len = 1;
            return None;
        }
        let index = self.index(key).unwrap_or(0);
        self.pages[index].0 = self.pages[index].0.min(key);
        let page = Self::writable(&mut self.pages[index].1);
        let old = page.insert(key, value);
        if old.is_none() {
            self.len += 1;
            if page.len() > MAX {
                let split = *page
                    .keys()
                    .nth(page.len() / 2)
                    .expect("nonempty buffer page");
                let right = page.split_off(&split);
                self.pages.insert(index + 1, (split, Arc::new(Page(right))));
            }
        }
        old
    }

    pub(super) fn update_or_insert(
        &mut self,
        key: u64,
        update: impl FnOnce(&mut V),
        default: impl FnOnce() -> V,
    ) {
        if self.pages.is_empty() {
            self.pages
                .push((key, Arc::new(Page(BTreeMap::from([(key, default())])))));
            self.len = 1;
            return;
        }
        let index = self.index(key).unwrap_or(0);
        self.pages[index].0 = self.pages[index].0.min(key);
        let page = Self::writable(&mut self.pages[index].1);
        match page.entry(key) {
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                update(slot.get_mut());
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(default());
                self.len += 1;
                if page.len() > MAX {
                    let split = *page
                        .keys()
                        .nth(page.len() / 2)
                        .expect("nonempty buffer page");
                    let right = page.split_off(&split);
                    self.pages.insert(index + 1, (split, Arc::new(Page(right))));
                }
            }
        }
    }

    pub(super) fn update_or_remove(
        &mut self,
        key: &u64,
        update: impl FnOnce(&mut V) -> bool,
    ) -> bool {
        let Some(index) = self.index(*key) else {
            return false;
        };
        if !self.pages[index].1.contains_key(key) {
            return false;
        }
        let page = Self::writable(&mut self.pages[index].1);
        let std::collections::btree_map::Entry::Occupied(mut slot) = page.entry(*key) else {
            return false;
        };
        if update(slot.get_mut()) {
            slot.remove();
            self.len -= 1;
            if page.is_empty() {
                self.pages.remove(index);
            } else {
                self.coalesce(index);
            }
        }
        true
    }

    pub(super) fn remove(&mut self, key: &u64) -> Option<V> {
        let index = self.index(*key)?;
        if !self.pages[index].1.contains_key(key) {
            return None;
        }
        let page = Self::writable(&mut self.pages[index].1);
        let value = page.remove(key);
        self.len -= 1;
        if page.is_empty() {
            self.pages.remove(index);
        } else {
            self.coalesce(index);
        }
        value
    }

    fn coalesce(&mut self, mut index: usize) {
        while self.pages.len() > 1 && self.pages[index].1.len() < MIN {
            let neighbour = [
                index.checked_sub(1),
                (index + 1 < self.pages.len()).then_some(index + 1),
            ]
            .into_iter()
            .flatten()
            .min_by_key(|&i| self.pages[i].1.len())
            .unwrap();
            if self.pages[index].1.len() + self.pages[neighbour].1.len() > MAX {
                break;
            }
            let left = index.min(neighbour);
            let right = self.pages.remove(index.max(neighbour)).1;
            let mut right = Arc::unwrap_or_clone(right).0;
            Self::writable(&mut self.pages[left].1).append(&mut right);
            index = left;
        }
    }
}
