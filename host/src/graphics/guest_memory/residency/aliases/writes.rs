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
            let ranges = &geometry.ranges;
            let Some(first) = ranges.first() else {
                continue;
            };
            let envelope = first.start..ranges.last().unwrap().end;
            // Search the existing observations, not every texel run. The
            // envelope only selects candidates; exact intersections revoke.
            let candidates: Vec<_> = releases.overlaps(envelope).map(|(r, _)| r).collect();
            for candidate in candidates {
                let first = ranges.partition_point(|r| r.end <= candidate.start);
                for range in ranges[first..]
                    .iter()
                    .take_while(|r| r.start < candidate.end)
                {
                    releases.remove(range.start.max(candidate.start)..range.end.min(candidate.end));
                }
            }
        }
    }
}
