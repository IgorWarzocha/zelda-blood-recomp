//! Persistent scalar register pages. CFG states and value-name snapshots share
//! untouched pages; a write copies only its page, retaining every DAG witness.
use super::Value;
use std::{ops::Index, sync::Arc};

const WORDS: usize = 16;
type Page = [Value; WORDS];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Bank<const PAGES: usize>([Arc<Page>; PAGES]);

impl<const PAGES: usize> Default for Bank<PAGES> {
    fn default() -> Self {
        let empty: Arc<Page> = Arc::new(std::array::from_fn(|_| None));
        Self(std::array::from_fn(|_| empty.clone()))
    }
}

impl<const PAGES: usize> Bank<PAGES> {
    pub(super) fn get(&self, index: usize) -> Option<&Value> {
        self.0.get(index / WORDS).map(|page| &page[index % WORDS])
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Value> + Clone {
        self.0.iter().flat_map(|page| page.iter())
    }

    pub(super) fn differences<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl Iterator<Item = (&'a Value, &'a Value)> {
        self.0
            .iter()
            .zip(&other.0)
            .filter(|(a, b)| !Arc::ptr_eq(a, b))
            .flat_map(|(a, b)| a.iter().zip(b.iter()))
    }

    pub(super) fn set(&mut self, index: usize, value: Value) {
        let identical = match (&self[index], &value) {
            (None, None) => true,
            (Some(old), Some(new)) => old.runtime_identity() == new.runtime_identity(),
            _ => false,
        };
        if !identical {
            Arc::make_mut(&mut self.0[index / WORDS])[index % WORDS] = value;
        }
    }

    /// Returning None keeps the exact old value/name, not a reconstructed
    /// equivalent expression. Read-only visits must not detach shared pages.
    pub(super) fn update(
        &mut self,
        mut replace: impl FnMut(usize, &Value) -> Option<Value>,
    ) -> bool {
        let mut changed = false;
        for (page_index, page) in self.0.iter_mut().enumerate() {
            for word in 0..WORDS {
                if let Some(value) = replace(page_index * WORDS + word, &page[word]) {
                    Arc::make_mut(page)[word] = value;
                    changed = true;
                }
            }
        }
        changed
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl<const PAGES: usize> Index<usize> for Bank<PAGES> {
    type Output = Value;
    fn index(&self, index: usize) -> &Value {
        &self.0[index / WORDS][index % WORDS]
    }
}
