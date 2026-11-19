//! Bound immutable envelopes by payload AND metadata; index actual source pages.
use super::*;
use std::collections::BTreeSet;

pub(super) struct Envelope {
    pub source: Source,
    pages: Vec<usize>,
    charge: usize,
}

#[derive(Default)]
pub(in crate::native::replay) struct Cache {
    pub(super) entries: BTreeMap<u64, Envelope>,
    pub(super) pages: BTreeMap<usize, BTreeSet<(u64, usize)>>,
    next_id: u64,
    charged: usize,
}

impl Cache {
    pub(super) fn insert(&mut self, source: Source, pages: Vec<usize>) -> Result<usize, Error> {
        // Include conservative tree/proof/index slack, not just tiny payloads.
        // One oversized latest envelope survives as a unit, never sliced into
        // uncharged Arcs pinning an arbitrarily large discarded publication.
        const BUDGET: usize = 128 * 1024 * 1024;
        let charge = source
            .bytes
            .capacity()
            .saturating_add(256)
            .saturating_add(source.fragments.len().saturating_mul(256))
            .saturating_add(pages.len().saturating_mul(256));
        let mut evicted = 0;
        while !self.entries.is_empty() && self.charged.saturating_add(charge) > BUDGET {
            let id = *self.entries.first_key_value().ok_or(Error::Argument)?.0;
            self.remove(id)?;
            evicted += 1;
        }
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Argument)?;
        let id = self.next_id;
        for (index, &page) in pages.iter().enumerate() {
            self.pages.entry(page).or_default().insert((id, index));
        }
        self.entries.insert(
            id,
            Envelope {
                source,
                pages,
                charge,
            },
        );
        self.charged = self.charged.saturating_add(charge);
        Ok(evicted)
    }

    fn remove(&mut self, id: u64) -> Result<(), Error> {
        let old = self.entries.remove(&id).ok_or(Error::Argument)?;
        self.charged -= old.charge;
        for (index, page) in old.pages.into_iter().enumerate() {
            let owners = self.pages.get_mut(&page).ok_or(Error::Argument)?;
            if !owners.remove(&(id, index)) {
                return Err(Error::Argument);
            }
            if owners.is_empty() {
                self.pages.remove(&page);
            }
        }
        Ok(())
    }

    pub(super) fn visit_fragments<'a>(
        &'a self,
        pages: Option<Range<usize>>,
        mut visit: impl FnMut(&'a Source, &'a Fragment),
    ) -> Result<(), Error> {
        let Some(pages) = pages else {
            for entry in self.entries.values().rev() {
                for fragment in &entry.source.fragments {
                    visit(&entry.source, fragment);
                }
            }
            return Ok(());
        };
        // The page index already identifies exact fragments. Keep newest
        // envelope first and original fragment order within one envelope.
        let mut keys: Vec<_> = self
            .pages
            .range(pages)
            .flat_map(|(_, keys)| keys.iter().copied())
            .collect();
        keys.sort_unstable_by_key(|&(id, index)| (std::cmp::Reverse(id), index));
        for envelope in keys.chunk_by(|a, b| a.0 == b.0) {
            let source = &self
                .entries
                .get(&envelope[0].0)
                .ok_or(Error::Argument)?
                .source;
            for &(_, index) in envelope {
                visit(source, source.fragments.get(index).ok_or(Error::Argument)?);
            }
        }
        Ok(())
    }
}
