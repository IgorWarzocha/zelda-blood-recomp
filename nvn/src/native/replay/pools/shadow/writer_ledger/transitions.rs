//! Phase-only changes retain interval nodes; range edits touch selected owners.
use super::*;

impl Ledger {
    pub(in super::super) fn seal(&mut self, last: vk::Recorded) {
        let entries = &mut self.entries;
        self.unsealed.retain(|id| {
            let writer = entries.get_mut(id).expect("unsealed writer is live");
            if last.covers(writer.recorded) {
                self.authority.seal(writer);
                writer.sealed = true;
                false
            } else {
                true
            }
        });
    }

    pub(in super::super) fn submit(&mut self, batch: vk::SubmittedBatch) {
        let mut resident = Vec::new();
        let entries = &mut self.entries;
        self.unsubmitted.retain(|id| {
            let writer = entries.get_mut(id).expect("unsubmitted writer is live");
            if batch.covers(writer.recorded) {
                self.authority.seal(writer);
                writer.submitted = true;
                if writer.publication.is_none() {
                    resident.push(*id);
                }
                false
            } else {
                true
            }
        });
        // Sealing precedes submission. Only these newly submitted records can
        // join resident neighbours; no later pending ID can be consumed here.
        for id in resident {
            self.make_resident(id);
        }
    }

    pub(in super::super) fn freeze(
        &mut self,
        range: &Range<usize>,
        publication: u64,
    ) -> Result<bool, Error> {
        let ids = self.matching_where(std::iter::once(range.clone()), |w| {
            w.publication.is_none() && !w.range.is_empty()
        });
        let covered = !ids.is_empty();
        for id in ids {
            let writer = &self.entries[&id];
            if range.start <= writer.range.start && writer.range.end <= range.end {
                self.authority.freeze(writer);
                // Whole-record freezing changes membership, not geometry.
                if writer.submitted {
                    self.resident.remove(&writer.range.start);
                }
                self.entries
                    .get_mut(&id)
                    .expect("selected writer is live")
                    .publication = Some(publication);
                self.publications.entry(publication).or_default().insert(id);
                continue;
            }
            let writer = self.remove(id);
            let lo = range.start.max(writer.range.start);
            let hi = range.end.min(writer.range.end);
            if writer.range.start < lo {
                self.push(Writer {
                    range: writer.range.start..lo,
                    ..writer.clone()
                })?;
            }
            self.push(Writer {
                range: lo..hi,
                publication: Some(publication),
                ..writer.clone()
            })?;
            if hi < writer.range.end {
                self.push(Writer {
                    range: hi..writer.range.end,
                    ..writer
                })?;
            }
        }
        Ok(covered)
    }

    pub(in super::super) fn relinquish(
        &mut self,
        ranges: &[Range<usize>],
    ) -> Result<Vec<Range<usize>>, Error> {
        if ranges.is_empty() || self.is_empty() {
            return Ok(Vec::new());
        }
        // Sorted disjoint texel cuts are already a useful recipe. Only arbitrary
        // callers need a normalized copy; every original hole remains intact.
        let mut normalized;
        let cuts = if ranges.iter().all(|r| r.start < r.end)
            && ranges.windows(2).all(|pair| pair[0].end <= pair[1].start)
        {
            ranges
        } else {
            normalized = ranges
                .iter()
                .filter(|r| !r.is_empty())
                .cloned()
                .collect::<Vec<_>>();
            super::super::union(&mut normalized);
            &normalized
        };
        let ids = self.matching_where(cuts.iter().cloned(), |w| w.publication.is_none());
        let mut transferred = Vec::new();
        for id in ids {
            let writer = self.remove(id);
            let first = cuts.partition_point(|cut| cut.end <= writer.range.start);
            let past = cuts.partition_point(|cut| cut.start < writer.range.end);
            let selected = &cuts[first..past];
            for cut in selected {
                let lo = cut.start.max(writer.range.start);
                let hi = cut.end.min(writer.range.end);
                if lo < hi {
                    transferred.push(lo..hi);
                }
            }
            for range in super::super::publication::uncovered(writer.range.clone(), selected) {
                self.push(Writer {
                    range,
                    ..writer.clone()
                })?;
            }
        }
        Ok(transferred)
    }
}
