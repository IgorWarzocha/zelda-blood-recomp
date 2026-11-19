//! Writer membership maintains geometry, phases and publication ownership.
use super::{Error, Range, Writer};
use crate::native::interval_tree::Tree;
use std::collections::{BTreeMap, BTreeSet};
mod transitions;

#[derive(Default)]
pub(super) struct Ledger {
    entries: BTreeMap<u64, Writer>,
    geometry: Tree,
    unsealed: BTreeSet<u64>,
    unsubmitted: BTreeSet<u64>,
    publications: BTreeMap<u64, BTreeSet<u64>>,
    // Submitted, unfrozen writers are disjoint maximal resident runs. Other
    // phases retain every original record, even where those ranges overlap.
    resident: BTreeMap<usize, u64>,
    next: u64,
}

impl Ledger {
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Writer> {
        self.entries.values()
    }

    pub(super) fn unsubmitted(&self) -> impl Iterator<Item = &Writer> {
        self.unsubmitted.iter().map(|id| &self.entries[id])
    }

    pub(super) fn get(&self, id: u64) -> &Writer {
        &self.entries[&id]
    }

    pub(super) fn push(&mut self, writer: Writer) -> Result<(), Error> {
        self.next = self.next.checked_add(1).ok_or(Error::Argument)?;
        let writer = self.merge_resident(writer);
        self.insert_raw(self.next, writer);
        Ok(())
    }

    pub(super) fn extend(
        &mut self,
        writers: impl IntoIterator<Item = Writer>,
    ) -> Result<(), Error> {
        for writer in writers {
            self.push(writer)?;
        }
        Ok(())
    }

    fn insert_raw(&mut self, id: u64, writer: Writer) {
        self.geometry
            .insert(writer.range.start as u64, writer.range.end as u64, id);
        if !writer.sealed {
            self.unsealed.insert(id);
        }
        if !writer.submitted {
            self.unsubmitted.insert(id);
        }
        if let Some(publication) = writer.publication {
            self.publications.entry(publication).or_default().insert(id);
        } else if writer.submitted {
            self.resident.insert(writer.range.start, id);
        }
        self.entries.insert(id, writer);
    }

    fn remove_record(&mut self, id: u64) -> Writer {
        let writer = self.entries.remove(&id).expect("indexed writer is live");
        self.geometry.remove(writer.range.start as u64, id);
        if !writer.sealed {
            self.unsealed.remove(&id);
        }
        if !writer.submitted {
            self.unsubmitted.remove(&id);
        }
        if writer.publication.is_none()
            && writer.submitted
            && self.resident.get(&writer.range.start) == Some(&id)
        {
            self.resident.remove(&writer.range.start);
        }
        writer
    }

    fn remove(&mut self, id: u64) -> Writer {
        let writer = self.remove_record(id);
        if let Some(publication) = writer.publication {
            let members = self
                .publications
                .get_mut(&publication)
                .expect("publication owns writer");
            members.remove(&id);
            if members.is_empty() {
                self.publications.remove(&publication);
            }
        }
        writer
    }

    pub(super) fn matching(&self, ranges: impl IntoIterator<Item = Range<usize>>) -> Vec<u64> {
        self.matching_where(ranges, |_| true)
    }

    fn matching_where(
        &self,
        ranges: impl IntoIterator<Item = Range<usize>>,
        select: impl Fn(&Writer) -> bool,
    ) -> Vec<u64> {
        let mut ids = Vec::new();
        for range in ranges.into_iter().filter(|range| !range.is_empty()) {
            self.geometry
                .visit_crossing_ids((range.start as u64, range.end as u64), |id| {
                    if select(&self.entries[&id]) {
                        ids.push(id);
                    }
                });
        }
        // Stable creation order without allocating a tree node for every hit.
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub(super) fn visit_overlapping(&self, range: Range<usize>, mut visit: impl FnMut(&Writer)) {
        if !range.is_empty() {
            self.geometry
                .visit_crossing_ids((range.start as u64, range.end as u64), |id| {
                    visit(&self.entries[&id]);
                });
        }
    }

    pub(super) fn overlaps(&self, range: &Range<usize>) -> bool {
        !range.is_empty()
            && self
                .geometry
                .intersects((range.start as u64, range.end as u64))
    }

    pub(super) fn any_overlapping(
        &self,
        range: Range<usize>,
        mut select: impl FnMut(&Writer) -> bool,
    ) -> bool {
        !range.is_empty()
            && self
                .geometry
                .any_crossing_id((range.start as u64, range.end as u64), |id| {
                    select(&self.entries[&id])
                })
    }

    pub(super) fn retire_publications(&mut self, ids: impl IntoIterator<Item = u64>) {
        for publication in ids {
            if let Some(members) = self.publications.remove(&publication) {
                for id in members {
                    self.remove_record(id);
                }
            }
        }
    }

    fn neighbour(&self, range: &Range<usize>) -> Option<u64> {
        self.resident
            .range(..=range.start)
            .next_back()
            .map(|(_, &id)| id)
            .filter(|id| self.entries[id].range.end >= range.start)
            .or_else(|| {
                self.resident
                    .range(range.start..=range.end)
                    .next()
                    .map(|(_, &id)| id)
            })
    }

    // Merge only resident neighbours. Pending and frozen writers never lose
    // their original recording, phase or publication identity.
    fn merge_resident(&mut self, mut writer: Writer) -> Writer {
        if writer.submitted && writer.publication.is_none() {
            while let Some(id) = self.neighbour(&writer.range) {
                let old = self.remove(id);
                if old.range.start < writer.range.start {
                    writer.recorded = old.recorded;
                }
                writer.range.start = writer.range.start.min(old.range.start);
                writer.range.end = writer.range.end.max(old.range.end);
                writer.epoch.0 = writer.epoch.0.max(old.epoch.0);
            }
        }
        writer
    }

    fn make_resident(&mut self, id: u64) {
        let range = &self.entries[&id].range;
        if self.neighbour(range).is_none() {
            // Submission changed only a phase. Preserve the interval node.
            self.resident.insert(range.start, id);
        } else {
            let writer = self.remove(id);
            let writer = self.merge_resident(writer);
            self.insert_raw(id, writer);
        }
    }
}
