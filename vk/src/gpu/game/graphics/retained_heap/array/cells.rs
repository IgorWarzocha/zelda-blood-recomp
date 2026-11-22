//! Sparse ordinal pages keep untouched cell leases in place.
use super::super::resident::Cell;
use std::{mem::size_of, sync::Arc};

const PAGE: u32 = 64;

#[derive(Default)]
pub(super) struct Cells {
    pages: Vec<Entries>,
}

struct Entries {
    number: u32,
    present: u64,
    cells: Vec<Arc<Cell>>,
}

impl Cells {
    pub fn get(&self, element: u32) -> Option<&Arc<Cell>> {
        let at = self
            .pages
            .binary_search_by_key(&(element / PAGE), |p| p.number)
            .ok()?;
        let page = &self.pages[at];
        let bit = 1u64 << (element % PAGE);
        (page.present & bit != 0)
            .then(|| &page.cells[(page.present & (bit - 1)).count_ones() as usize])
    }

    /// Only newly published, sorted unique ordinals enter this owner.
    /// A page moves at most its own 64 cell references, never the whole table.
    pub fn insert(&mut self, values: Vec<(u32, Arc<Cell>)>) -> usize {
        let mut added = 0;
        let mut values = values.into_iter().peekable();
        while let Some(&(element, _)) = values.peek() {
            let number = element / PAGE;
            let at = match self.pages.binary_search_by_key(&number, |p| p.number) {
                Ok(at) => at,
                Err(at) => {
                    let before = self.pages.capacity();
                    self.pages.insert(
                        at,
                        Entries {
                            number,
                            present: 0,
                            cells: Vec::new(),
                        },
                    );
                    added += (self.pages.capacity() - before) * size_of::<Entries>();
                    at
                }
            };
            let page = &mut self.pages[at];
            let before = page.cells.capacity();
            while values.peek().is_some_and(|(e, _)| *e / PAGE == number) {
                let (element, cell) = values.next().unwrap();
                let bit = 1u64 << (element % PAGE);
                debug_assert_eq!(page.present & bit, 0);
                let at = (page.present & (bit - 1)).count_ones() as usize;
                page.cells.insert(at, cell);
                page.present |= bit;
            }
            added += (page.cells.capacity() - before) * size_of::<Arc<Cell>>();
        }
        added
    }
}
