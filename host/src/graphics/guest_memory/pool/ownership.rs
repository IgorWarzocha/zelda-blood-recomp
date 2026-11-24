//! The live mapping owner maintains reverse physical-page membership.
//! Admitted immutable Index snapshots do not copy this retirement index.
use super::*;
use std::ops::Range;

impl Pools {
    pub(super) fn insert_page(&mut self, va: u64, pool: Arc<Pool>, offset: u64) {
        debug_assert!(!self.pages.contains_key(&va));
        self.mapped_pages.entry(pool.serial).or_default().insert(va);
        if pool.source.is_some() {
            self.cpu_pages.insert(va);
        }
        self.pages.insert(va, (pool, offset));
    }

    pub(super) fn remove_page(&mut self, va: u64) {
        if let Some((pool, _)) = self.pages.remove(&va) {
            let pages = self.mapped_pages.get_mut(&pool.serial).unwrap();
            pages.remove(&va);
            if pages.is_empty() {
                self.mapped_pages.remove(&pool.serial);
            }
        }
        self.cpu_pages.remove(&va);
    }

    pub(super) fn retirement_pages(&self, pool: &Pool) -> BTreeSet<u64> {
        self.mapped_pages
            .get(&pool.serial)
            .into_iter()
            .flatten()
            .copied()
            .chain(
                self.pages
                    .range(pool.address..pool.address + pool.size)
                    .map(|(&va, _)| va),
            )
            .collect()
    }

    pub(in crate::graphics::guest_memory) fn backing_ranges(
        &self,
        serial: u64,
    ) -> impl Iterator<Item = Range<u64>> {
        let mut pages = self
            .mapped_pages
            .get(&serial)
            .into_iter()
            .flatten()
            .copied()
            .peekable();
        std::iter::from_fn(move || {
            let start = pages.next()?;
            let mut end = start + PAGE;
            while pages.peek() == Some(&end) {
                pages.next();
                end += PAGE;
            }
            Some(start..end)
        })
    }
}
