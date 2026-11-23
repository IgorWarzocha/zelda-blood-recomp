//! Persistent register pages for source-analysis facts and scalar witnesses.
use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Bank<T, const PAGES: usize = 16, const WORDS: usize = 16>(
    [Arc<[T; WORDS]>; PAGES],
);

impl<T: Clone + Default, const PAGES: usize, const WORDS: usize> Default for Bank<T, PAGES, WORDS> {
    fn default() -> Self {
        let empty = Arc::new(std::array::from_fn(|_| T::default()));
        Self(std::array::from_fn(|_| empty.clone()))
    }
}

impl<T, const PAGES: usize, const WORDS: usize> Bank<T, PAGES, WORDS> {
    pub(super) fn get(&self, index: usize) -> Option<&T> {
        self.0.get(index / WORDS).map(|page| &page[index % WORDS])
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &T> + Clone {
        self.0.iter().flat_map(|page| page.iter())
    }

    pub(super) fn differences<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl Iterator<Item = (&'a T, &'a T)> {
        self.0
            .iter()
            .zip(&other.0)
            .filter(|(a, b)| !Arc::ptr_eq(a, b))
            .flat_map(|(a, b)| a.iter().zip(b.iter()))
    }
}

impl<T: Clone, const PAGES: usize, const WORDS: usize> Bank<T, PAGES, WORDS> {
    /// None preserves the exact old value and its shared page.
    pub(super) fn update(&mut self, mut replace: impl FnMut(usize, &T) -> Option<T>) -> bool {
        let mut changed = false;
        for (page_index, page) in self.0.iter_mut().enumerate() {
            changed |= update_page(page, |word, value| {
                replace(page_index * WORDS + word, value)
            });
        }
        changed
    }

    pub(super) fn update_pairs(
        &mut self,
        other: &Self,
        mut replace: impl FnMut(&T, &T) -> Option<T>,
    ) -> bool {
        let mut changed = false;
        for (page, incoming) in self.0.iter_mut().zip(&other.0) {
            if !Arc::ptr_eq(page, incoming) {
                changed |= update_page(page, |word, value| replace(value, &incoming[word]));
            }
        }
        changed
    }

    pub(super) fn fill(&mut self, value: T) {
        let page = Arc::new(std::array::from_fn(|_| value.clone()));
        self.0 = std::array::from_fn(|_| page.clone());
    }
}

fn update_page<T: Clone, const WORDS: usize>(
    page: &mut Arc<[T; WORDS]>,
    mut replace: impl FnMut(usize, &T) -> Option<T>,
) -> bool {
    let first = (0..WORDS).find_map(|word| replace(word, &page[word]).map(|value| (word, value)));
    let Some((word, value)) = first else {
        return false;
    };
    // After the first write, retain the exclusive COW reference for the page.
    let page = Arc::make_mut(page);
    page[word] = value;
    for word in word + 1..WORDS {
        if let Some(value) = replace(word, &page[word]) {
            page[word] = value;
        }
    }
    true
}

impl<T: Clone + PartialEq, const PAGES: usize, const WORDS: usize> Bank<T, PAGES, WORDS> {
    /// A transformed incoming value can differ even when its page is shared.
    /// Only identity transfers may skip equal pages or equal register facts.
    pub(super) fn merge(
        &mut self,
        other: &Self,
        identity: bool,
        mut merge: impl FnMut(&T, &T) -> Option<T>,
    ) -> bool {
        let mut changed = false;
        for (page, incoming) in self.0.iter_mut().zip(&other.0) {
            if identity && Arc::ptr_eq(page, incoming) {
                continue;
            }
            for word in 0..WORDS {
                if identity && page[word] == incoming[word] {
                    continue;
                }
                if let Some(value) = merge(&page[word], &incoming[word]) {
                    Arc::make_mut(page)[word] = value;
                    changed = true;
                }
            }
        }
        changed
    }
}

impl<T: Clone + Default, const PAGES: usize, const WORDS: usize> Bank<T, PAGES, WORDS> {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl<T: Clone + Default + PartialEq, const PAGES: usize, const WORDS: usize> Bank<T, PAGES, WORDS> {
    pub(super) fn reset(&mut self, index: usize) {
        let empty = T::default();
        if self[index] != empty {
            self[index] = empty;
        }
    }
}

impl<T, const PAGES: usize, const WORDS: usize> Index<usize> for Bank<T, PAGES, WORDS> {
    type Output = T;
    fn index(&self, index: usize) -> &T {
        &self.0[index / WORDS][index % WORDS]
    }
}

impl<T: Clone, const PAGES: usize, const WORDS: usize> IndexMut<usize> for Bank<T, PAGES, WORDS> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        &mut Arc::make_mut(&mut self.0[index / WORDS])[index % WORDS]
    }
}
