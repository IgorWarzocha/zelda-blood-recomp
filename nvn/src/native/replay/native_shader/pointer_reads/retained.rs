//! Ordered scalar output survives command completion within its original CPU cut.
use super::{Cut, Error, Read, Span};
use crate::native::replay::backing_index::BackingIndex;
use std::collections::{BTreeMap, HashMap};

type Key = (u64, u64);
type Versions = crate::native::range_versions::Versions;

#[derive(Default)]
pub(super) struct Sources {
    cuts: BTreeMap<Cut, HashMap<Key, u64>>,
    reads: HashMap<u64, Read>,
    index: BackingIndex,
    next: u64,
    bytes: usize,
}

fn charge(read: &Read) -> usize {
    std::mem::size_of::<Read>()
        + 256 // Allocation, lookup and alias-index metadata per scalar.
        + read.bytes.as_ref().map_or(0, |bytes| bytes.capacity())
}

impl Sources {
    pub(super) fn insert(&mut self, read: Read) -> Result<(), Error> {
        // Unvalidated tickets and missing physical lineage are not sources.
        if read.bytes.is_none() || read.copies.is_none() {
            return Ok(());
        }
        self.bytes += charge(&read);
        let key = (read.address, read.span.size);
        self.next = self.next.checked_add(1).ok_or(Error::Argument)?;
        let id = self.next;
        if let Some(old) = self.cuts.entry(read.cut).or_default().insert(key, id) {
            self.remove(old);
        }
        self.index.insert(id, read.span);
        self.reads.insert(id, read);
        // Retire whole capture cuts, not individual pointer words from a cut.
        // This cache grants no live ownership, so eviction only removes a
        // copy source. Missing alternatives retain ordinary coverage/guards.
        const BUDGET: usize = 1024 * 1024;
        while self.bytes > BUDGET {
            let Some((cut, reads)) = self.cuts.pop_first() else {
                break;
            };
            for &id in reads.values() {
                self.remove(id);
            }
            eprintln!(
                "nvn: retired ordered scalar GPU cut={cut:?} sources={} retained_bytes={}; immutable copy-source budget, no guest completion",
                reads.len(),
                self.bytes
            );
        }
        Ok(())
    }

    fn remove(&mut self, id: u64) {
        if let Some(read) = self.reads.remove(&id) {
            self.bytes -= charge(&read);
            self.index.remove(&id);
        }
    }

    pub(super) fn at(&self, cut: Cut, spans: &[Span]) -> impl Iterator<Item = &Read> {
        self.index
            .overlapping(spans)
            .into_iter()
            .filter_map(move |id| self.reads.get(&id).filter(|read| read.cut == cut))
    }

    pub(super) fn invalidate_inputs(
        &mut self,
        copies: &[(Span, &[u8])],
        before: &Versions,
        after: &Versions,
    ) -> Result<(), Error> {
        let spans: Vec<_> = copies.iter().map(|(span, _)| *span).collect();
        for id in self.index.overlapping(&spans) {
            let read = self.reads.get_mut(&id).ok_or(Error::Argument)?;
            if !read.copied(copies, before, after)? {
                let cut = read.cut;
                let key = (read.address, read.span.size);
                self.remove(id);
                let entries = self.cuts.get_mut(&cut).ok_or(Error::Argument)?;
                entries.remove(&key);
                if entries.is_empty() {
                    self.cuts.remove(&cut);
                }
            }
        }
        Ok(())
    }
}
