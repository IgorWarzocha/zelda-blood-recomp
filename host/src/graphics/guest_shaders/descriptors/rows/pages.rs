//! Immutable typed physical pages compose a catalogue without copying its rows.
use super::*;
use std::{
    collections::btree_map,
    slice,
    sync::{Mutex, OnceLock},
};

pub(in crate::graphics::guest_shaders) struct RowPage<V> {
    pub entries: Box<[(u32, (V, u32))]>,
    pub admitted_inputs: OnceLock<()>,
    pub native: OnceLock<Arc<[nvn::SampledRow]>>,
    pub complete: OnceLock<Arc<nvn::SampledPage>>,
    pub native_build: Mutex<()>,
}
impl<V> RowPage<V> {
    pub fn new(entries: Vec<(u32, (V, u32))>) -> Self {
        Self {
            entries: entries.into_boxed_slice(),
            admitted_inputs: Default::default(),
            native: Default::default(),
            complete: Default::default(),
            native_build: Default::default(),
        }
    }
    pub fn retained_bytes(&self) -> usize {
        use std::mem::{size_of, size_of_val};
        // Reserve the exact eventual native row array once. This bound stays
        // constant when its successful lazy publication becomes visible.
        size_of::<Self>()
            + 4 * size_of::<usize>()
            + size_of_val(self.entries.as_ref())
            + self.entries.len() * size_of::<nvn::SampledRow>()
            + nvn::SampledPage::reserved_metadata_bytes(self.entries.len())
    }
}

pub(in crate::graphics::guest_shaders) struct Segments<V> {
    pub pages: Vec<Arc<RowPage<V>>>,
    count: usize,
}
impl<V> Segments<V> {
    pub fn new(pages: Vec<Arc<RowPage<V>>>) -> Self {
        debug_assert!(pages.iter().all(|p| !p.entries.is_empty()));
        debug_assert!(
            pages
                .windows(2)
                .all(|pair| { pair[0].entries.last().unwrap().0 < pair[1].entries[0].0 })
        );
        let count = pages.iter().map(|p| p.entries.len()).sum();
        Self { pages, count }
    }
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn get(&self, key: &u32) -> Option<&(V, u32)> {
        let index = self.pages.partition_point(|page| page.entries[0].0 <= *key);
        let page = self.pages.get(index.checked_sub(1)?)?;
        let at = page.entries.binary_search_by_key(key, |row| row.0).ok()?;
        Some(&page.entries[at].1)
    }
    pub fn iter(&self) -> Iter<'_, V> {
        Iter {
            source: Source::Pages {
                pages: self.pages.iter(),
                current: [].iter(),
            },
            left: self.count,
        }
    }
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &u32> + Clone {
        self.iter().map(|(key, _)| key)
    }
    pub fn values(&self) -> impl ExactSizeIterator<Item = &(V, u32)> {
        self.iter().map(|(_, value)| value)
    }
}

enum Source<'a, V> {
    Direct(btree_map::Iter<'a, u32, (V, u32)>),
    Pages {
        pages: slice::Iter<'a, Arc<RowPage<V>>>,
        current: slice::Iter<'a, (u32, (V, u32))>,
    },
}
pub(in crate::graphics::guest_shaders) struct Iter<'a, V> {
    source: Source<'a, V>,
    left: usize,
}
impl<'a, V> Iter<'a, V> {
    pub(super) fn direct(rows: &'a Entries<V>) -> Self {
        Self {
            source: Source::Direct(rows.iter()),
            left: rows.len(),
        }
    }
}
impl<V> Clone for Iter<'_, V> {
    fn clone(&self) -> Self {
        let source = match &self.source {
            Source::Direct(rows) => Source::Direct(rows.clone()),
            Source::Pages { pages, current } => Source::Pages {
                pages: pages.clone(),
                current: current.clone(),
            },
        };
        Self {
            source,
            left: self.left,
        }
    }
}
impl<'a, V> Iterator for Iter<'a, V> {
    type Item = (&'a u32, &'a (V, u32));
    fn next(&mut self) -> Option<Self::Item> {
        let row = match &mut self.source {
            Source::Direct(rows) => rows.next(),
            Source::Pages { pages, current } => loop {
                if let Some((key, value)) = current.next() {
                    break Some((key, value));
                }
                *current = pages.next()?.entries.iter();
            },
        };
        if row.is_some() {
            self.left -= 1;
        }
        row
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}
impl<V> ExactSizeIterator for Iter<'_, V> {}
