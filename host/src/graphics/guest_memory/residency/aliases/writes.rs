//! Content changes remain observable when an image's producer plane is unchanged.
//! Retain one exact geometry per cut instead of reinserting its runs per draw.
use super::*;

#[derive(Default)]
pub(super) struct Journal(HashMap<usize, Arc<AliasGeometry>>);

impl Journal {
    pub(super) fn record(&mut self, geometry: &Arc<AliasGeometry>) {
        self.0
            .entry(Arc::as_ptr(geometry) as usize)
            .or_insert_with(|| geometry.clone());
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn invalidate(
        &self,
        observed: &mut observed::Observed,
        releases: &mut Intervals<HostVisible>,
    ) {
        for geometry in self.0.values() {
            observed.invalidate_image(geometry);
            if !releases.any() {
                continue;
            }
            releases.remove_disjoint(&geometry.ranges);
        }
    }
}

/// Actual writes whose accepted raw owner did not need an overlay mutation.
/// Sealed once after ordered preparation, before any submission observer uses it.
#[derive(Default)]
pub(super) struct RawJournal(Vec<Range<u64>>);

impl RawJournal {
    pub(super) fn record(&mut self, range: Range<u64>) {
        if let Some(last) = self.0.last_mut()
            && last.start <= range.end
            && range.start <= last.end
        {
            last.start = last.start.min(range.start);
            last.end = last.end.max(range.end);
        } else {
            self.0.push(range);
        }
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn seal(&mut self) {
        coalesce(&mut self.0);
    }

    pub(super) fn overlaps(&self, range: &Range<u64>) -> bool {
        let first = self.0.partition_point(|write| write.end <= range.start);
        self.0
            .get(first)
            .is_some_and(|write| write.start < range.end)
    }

    pub(super) fn invalidate(
        &self,
        observed: &mut observed::Observed,
        releases: &mut Intervals<HostVisible>,
    ) {
        observed.invalidate_raw(self);
        releases.remove_disjoint(&self.0);
    }
}

pub(super) fn coalesce(ranges: &mut Vec<Range<u64>>) {
    ranges.sort_unstable_by_key(|range| range.start);
    let mut count = 0;
    for index in 0..ranges.len() {
        if count != 0 && ranges[index].start <= ranges[count - 1].end {
            ranges[count - 1].end = ranges[count - 1].end.max(ranges[index].end);
        } else {
            ranges.swap(count, index);
            count += 1;
        }
    }
    ranges.truncate(count);
}
