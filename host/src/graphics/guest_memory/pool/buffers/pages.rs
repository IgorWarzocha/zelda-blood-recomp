//! Snapshots share ordered pages; only a changed page copies its values.
use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const MAX: usize = 128;
const MIN: usize = MAX / 4;

pub(super) struct Pages<V, const KIND: usize> {
    pages: Vec<(u64, Arc<Page<V, KIND>>)>,
    len: usize,
}

struct Page<V, const KIND: usize>(BTreeMap<u64, V>);

impl<V: Clone, const KIND: usize> Clone for Page<V, KIND> {
    fn clone(&self) -> Self {
        let counts = &COUNTS[KIND];
        counts.page_copies.fetch_add(1, Ordering::Relaxed);
        counts
            .copied_rows
            .fetch_add(self.0.len() as u64, Ordering::Relaxed);
        Self(self.0.clone())
    }
}

impl<V, const KIND: usize> std::ops::Deref for Page<V, KIND> {
    type Target = BTreeMap<u64, V>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<V, const KIND: usize> Default for Pages<V, KIND> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            len: 0,
        }
    }
}

impl<V, const KIND: usize> Clone for Pages<V, KIND> {
    fn clone(&self) -> Self {
        let counts = &COUNTS[KIND];
        counts.index_copies.fetch_add(1, Ordering::Relaxed);
        counts
            .index_pages
            .fetch_add(self.pages.len() as u64, Ordering::Relaxed);
        Self {
            pages: self.pages.clone(),
            len: self.len,
        }
    }
}

impl<V, const KIND: usize> Pages<V, KIND> {
    pub(super) fn len(&self) -> usize {
        self.len
    }
    pub(super) fn page_count(&self) -> usize {
        self.pages.len()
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

impl<V: Clone, const KIND: usize> Pages<V, KIND> {
    fn writable(page: &mut Arc<Page<V, KIND>>) -> &mut BTreeMap<u64, V> {
        &mut Arc::make_mut(page).0
    }

    pub(super) fn get_mut(&mut self, key: &u64) -> Option<&mut V> {
        let index = self.index(*key)?;
        let page = &mut self.pages[index].1;
        if !page.contains_key(key) {
            return None;
        }
        Self::writable(page).get_mut(key)
    }

    pub(super) fn insert(&mut self, key: u64, value: V) {
        if self.pages.is_empty() {
            self.pages
                .push((key, Arc::new(Page(BTreeMap::from([(key, value)])))));
            self.len = 1;
            return;
        }
        let index = self.index(key).unwrap_or(0);
        self.pages[index].0 = self.pages[index].0.min(key);
        let page = Self::writable(&mut self.pages[index].1);
        if page.insert(key, value).is_none() {
            self.len += 1;
        }
        if page.len() > MAX {
            let split = *page
                .keys()
                .nth(page.len() / 2)
                .expect("nonempty buffer page");
            let right = page.split_off(&split);
            self.pages.insert(index + 1, (split, Arc::new(Page(right))));
            COUNTS[KIND].splits.fetch_add(1, Ordering::Relaxed);
        }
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
            COUNTS[KIND].merges.fetch_add(1, Ordering::Relaxed);
            index = left;
        }
    }
}

#[derive(Default)]
struct Counts {
    index_copies: AtomicU64,
    index_pages: AtomicU64,
    page_copies: AtomicU64,
    copied_rows: AtomicU64,
    splits: AtomicU64,
    merges: AtomicU64,
}

static COUNTS: [Counts; 3] = [const {
    Counts {
        index_copies: AtomicU64::new(0),
        index_pages: AtomicU64::new(0),
        page_copies: AtomicU64::new(0),
        copied_rows: AtomicU64::new(0),
        splits: AtomicU64::new(0),
        merges: AtomicU64::new(0),
    }
}; 3];

pub(super) struct Diagnostics;
pub(super) fn diagnostics() -> Diagnostics {
    Diagnostics
}
impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, counts) in ["entry", "address", "overlap"].into_iter().zip(&COUNTS) {
            write!(
                f,
                " {name}_index_copies={} {name}_index_pages={} {name}_page_copies={} {name}_copied_rows={} {name}_splits={} {name}_merges={}",
                counts.index_copies.load(Ordering::Relaxed),
                counts.index_pages.load(Ordering::Relaxed),
                counts.page_copies.load(Ordering::Relaxed),
                counts.copied_rows.load(Ordering::Relaxed),
                counts.splits.load(Ordering::Relaxed),
                counts.merges.load(Ordering::Relaxed)
            )?;
        }
        Ok(())
    }
}
