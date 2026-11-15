//! A private native input keeps its complete admitted CPU-cut lineage.
use super::*;
use crate::native::asynchronous::NativeInputCut;

type Cut = (u64, u64);

#[derive(Clone, Copy)]
struct Source {
    end: u64,
    cut: Cut,
    native: u64,
    copy: u64,
}

#[derive(Default)]
pub(super) struct Sources {
    cuts: BTreeMap<Cut, Generation>,
}

struct Generation {
    scope: NativeInputCut,
    ranges: BTreeMap<u64, Source>,
}

impl Sources {
    fn query(map: &BTreeMap<u64, Source>, range: &Range<u64>) -> Vec<(u64, Source)> {
        if range.is_empty() {
            return Vec::new();
        }
        let first = map
            .range(..=range.start)
            .next_back()
            .filter(|(_, source)| source.end > range.start)
            .map_or(range.start, |(&start, _)| start);
        map.range(first..range.end)
            .map(|(&start, &source)| (start, source))
            .collect()
    }

    fn overlapping(&self, cut: &NativeInputCut, range: &Range<u64>) -> Vec<(u64, Source)> {
        self.cuts
            .get(&cut.key())
            .filter(|generation| generation.scope.alive() && generation.scope.same(cut))
            .map_or_else(Vec::new, |generation| {
                Self::query(&generation.ranges, range)
            })
    }

    fn all_overlapping(&self, range: &Range<u64>) -> Vec<(u64, Source)> {
        self.cuts
            .values()
            .flat_map(|generation| Self::query(&generation.ranges, range))
            .collect()
    }

    fn prune(&mut self) {
        self.cuts.retain(|_, generation| generation.scope.alive());
    }

    fn replace(
        &mut self,
        cut: &NativeInputCut,
        mut start: u64,
        mut source: Source,
    ) -> Result<(), Error> {
        let same = |a: Source, b: Source| a.native == b.native && a.copy == b.copy;
        let generation = self.cuts.entry(cut.key()).or_insert_with(|| Generation {
            scope: cut.clone(),
            ranges: BTreeMap::new(),
        });
        if !generation.scope.same(cut) {
            return Err(Error::Argument);
        }
        let map = &mut generation.ranges;
        if map
            .range(..=start)
            .next_back()
            .is_some_and(|(_, old)| old.end >= source.end && same(*old, source))
        {
            return Ok(());
        }
        for (old_start, old) in Self::query(map, &(start..source.end)) {
            map.remove(&old_start);
            if old_start < start {
                map.insert(old_start, Source { end: start, ..old });
            }
            if old.end > source.end {
                map.insert(source.end, old);
            }
        }
        if let Some((&before, _)) = map
            .range(..start)
            .next_back()
            .filter(|(_, previous)| previous.end == start && same(**previous, source))
        {
            map.remove(&before);
            start = before;
        }
        if let Some(next) = map
            .get(&source.end)
            .copied()
            .filter(|&next| same(next, source))
        {
            map.remove(&source.end);
            source.end = next.end;
        }
        map.insert(start, source);
        Ok(())
    }
}

impl Shadow {
    pub(in crate::native::replay) fn packet_source_facts(
        &self,
        runtime: &Runtime,
        offset: u64,
        size: u64,
    ) -> Result<Vec<String>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let records = state
            .packet_sources
            .all_overlapping(&(offset..offset + size));
        let copies = state.copies.snapshot();
        let mut facts = Vec::new();
        for &(start, source) in records.iter().take(8) {
            let lo = start.max(offset);
            let hi = source.end.min(offset + size);
            let native = runtime.native_content_version(self.span.serial, lo, hi - lo)?;
            let copy = copies.version(lo, hi - lo)?;
            facts.push(format!("offset={lo:#x} bytes={} cut={:?} native-original-current={}-{} copy-original-current={}-{}",
                hi - lo, source.cut, source.native, native, source.copy, copy));
        }
        if records.len() > 8 {
            facts.push(format!("omitted={}", records.len() - 8));
        }
        Ok(facts)
    }

    pub(in crate::native::replay) fn protect_packet_sources(
        &self,
        runtime: &Runtime,
        cut: &NativeInputCut,
        offset: u64,
        size: u64,
        scope: &InputScope,
    ) -> Result<(), Error> {
        let ranges = self.packet_source_ranges(runtime, cut, &[offset..offset + size])?;
        let ranges = ranges
            .into_iter()
            .map(|range| self.range(range.start, range.end - range.start))
            .collect::<Result<Vec<_>, _>>()?;
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.queued_inputs.protect(scope, &ranges)
    }

    pub(in crate::native::replay) fn remember_packet_sources(
        &self,
        runtime: &Runtime,
        cut: &NativeInputCut,
        ranges: &[Range<u64>],
    ) -> Result<(), Error> {
        if ranges.is_empty() {
            return Ok(());
        }
        if !cut.alive() {
            return Err(Error::Argument);
        }
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.packet_sources.prune();
        let requests: Vec<_> = ranges
            .iter()
            .map(|range| (range.start, range.end - range.start))
            .collect();
        let versions = runtime.native_content_segments(self.span.serial, &requests)?;
        let copies = state.copies.snapshot();
        for (offset, size, native) in versions {
            self.range(offset, size)?;
            for (start, size, copy) in copies.segments(offset, size)? {
                state.packet_sources.replace(
                    cut,
                    start,
                    Source {
                        end: start + size,
                        cut: cut.key(),
                        native,
                        copy,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn packet_source_ranges(
        &self,
        runtime: &Runtime,
        cut: &NativeInputCut,
        ranges: &[Range<u64>],
    ) -> Result<Vec<Range<u64>>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut candidates = Vec::new();
        let copies = state.copies.snapshot();
        for range in ranges {
            for (start, source) in state.packet_sources.overlapping(cut, range) {
                let lo = start.max(range.start);
                let hi = source.end.min(range.end);
                if copies.version(lo, hi - lo)? == source.copy {
                    candidates.push((lo, hi, source.native));
                }
            }
        }
        let requests: Vec<_> = candidates
            .iter()
            .map(|&(lo, hi, _)| (lo, hi - lo))
            .collect();
        Ok(candidates
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &requests)?)
            .filter_map(|((lo, hi, original), current)| (original == current).then_some(lo..hi))
            .collect())
    }

    pub(in crate::native::replay) fn remember_packet_capture(
        &self,
        runtime: &Runtime,
        cut: &NativeInputCut,
        spans: &[Span],
        coverage: &[Range<u64>],
    ) -> Result<(), Error> {
        let mut local = Vec::new();
        let mut base = 0;
        for span in spans {
            if span.serial == self.span.serial {
                for range in coverage {
                    let lo = range.start.max(base);
                    let hi = range.end.min(base + span.size);
                    if lo < hi {
                        local.push(span.offset + lo - base..span.offset + hi - base);
                    }
                }
            }
            base += span.size;
        }
        self.remember_packet_sources(runtime, cut, &local)
    }

    pub(in crate::native::replay) fn packet_capture_ranges(
        &self,
        runtime: &Runtime,
        cut: &NativeInputCut,
        spans: &[Span],
    ) -> Result<Vec<Range<u64>>, Error> {
        let mut covered = Vec::new();
        let mut base = 0;
        for span in spans {
            if span.serial == self.span.serial {
                for range in self.packet_source_ranges(
                    runtime,
                    cut,
                    &[span.offset..span.offset + span.size],
                )? {
                    covered.push(base + range.start - span.offset..base + range.end - span.offset);
                }
            }
            base += span.size;
        }
        if !covered.is_empty() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static CHECKED: AtomicU64 = AtomicU64::new(0);
            let count = CHECKED.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: packet-native input candidates={count} backing={} cut={:?} checked_bytes={} ranges_first2={:?}; complete admitted intervals, exact native/copy lineage, no CPU ownership or completion",
                    self.span.serial,
                    cut.key(),
                    covered.iter().map(|r| r.end - r.start).sum::<u64>(),
                    covered.iter().take(2).collect::<Vec<_>>()
                );
            }
        }
        Ok(covered)
    }
}
