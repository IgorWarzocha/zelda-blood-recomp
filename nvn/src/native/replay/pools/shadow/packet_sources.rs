//! A private native input keeps its complete admitted CPU-cut lineage.
use super::*;
use crate::native::asynchronous::NativeInputCut;
mod lineage;
use lineage::{Lineage, Observed, Revision};

type Cut = (u64, u64);

#[derive(Clone)]
struct Source {
    end: u64,
    cut: Cut,
    lineage: Lineage,
}

#[derive(Default)]
pub(super) struct Sources {
    cuts: BTreeMap<Cut, Generation>,
}

struct Generation {
    scope: NativeInputCut,
    ranges: BTreeMap<u64, Source>,
    // Observation identity retains no historical trees. Each admitted interval
    // owns only its original selected values, independent of later mutations.
    current: Revision,
}

impl Sources {
    fn query<'a>(
        map: &'a BTreeMap<u64, Source>,
        range: &Range<u64>,
    ) -> std::collections::btree_map::Range<'a, u64, Source> {
        if range.is_empty() {
            return map.range(range.end..range.end);
        }
        let first = map
            .range(..=range.start)
            .next_back()
            .filter(|(_, source)| source.end > range.start)
            .map_or(range.start, |(&start, _)| start);
        map.range(first..range.end)
    }

    fn overlapping<'a>(
        &'a self,
        cut: &NativeInputCut,
        range: &Range<u64>,
    ) -> impl Iterator<Item = (&'a u64, &'a Source)> {
        self.cuts
            .get(&cut.key())
            .filter(|generation| generation.scope.alive() && generation.scope.same(cut))
            .map(|generation| Self::query(&generation.ranges, range))
            .into_iter()
            .flatten()
    }

    fn all_overlapping<'a>(
        &'a self,
        range: &'a Range<u64>,
    ) -> impl Iterator<Item = (&'a u64, &'a Source)> {
        self.cuts
            .values()
            .flat_map(|generation| Self::query(&generation.ranges, range))
    }

    fn prune(&mut self) {
        self.cuts.retain(|_, generation| generation.scope.alive());
    }

    fn remember(
        &mut self,
        cut: &NativeInputCut,
        ranges: &[Range<u64>],
        observed: &Observed<'_>,
    ) -> Result<(), Error> {
        self.prune();
        if ranges.iter().all(Range::is_empty) {
            return Ok(());
        }
        let mut unchanged = false;
        let generation = match self.cuts.entry(cut.key()) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                let generation = entry.into_mut();
                if !generation.scope.same(cut) {
                    return Err(Error::Argument);
                }
                if generation.current == observed.revision {
                    unchanged = true;
                } else {
                    generation.current = observed.revision;
                }
                generation
            }
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Generation {
                scope: cut.clone(),
                ranges: BTreeMap::new(),
                current: observed.revision,
            }),
        };
        let mut covered = 0;
        let mut admitted = 0;
        for range in ranges.iter().filter(|range| !range.is_empty()) {
            admitted += 1;
            if generation.covered(range, observed)? {
                covered += 1;
                continue;
            }
            covered += usize::from(generation.replace(
                range.start,
                Source {
                    end: range.end,
                    cut: cut.key(),
                    lineage: Lineage::capture(observed, range)?,
                },
            ));
        }
        self.report(unchanged, admitted, covered);
        Ok(())
    }

    fn report(&self, unchanged: bool, ranges: usize, covered: usize) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static REQUESTS: AtomicU64 = AtomicU64::new(0);
        static UNCHANGED: AtomicU64 = AtomicU64::new(0);
        static RANGES: AtomicU64 = AtomicU64::new(0);
        static COVERED: AtomicU64 = AtomicU64::new(0);
        UNCHANGED.fetch_add(u64::from(unchanged), Relaxed);
        RANGES.fetch_add(ranges as u64, Relaxed);
        COVERED.fetch_add(covered as u64, Relaxed);
        let requests = REQUESTS.fetch_add(1, Relaxed) + 1;
        if !requests.is_power_of_two() {
            return;
        }
        let mut intervals = 0;
        let mut uniform = 0;
        let mut segments = 0;
        let mut trees = 0;
        let mut bytes = 0usize;
        for generation in self.cuts.values() {
            intervals += generation.ranges.len();
            bytes = bytes.saturating_add(std::mem::size_of::<Generation>() + 32);
            for source in generation.ranges.values() {
                uniform += usize::from(source.lineage.uniform());
                let footprint = source.lineage.footprint();
                segments += footprint.0;
                trees += footprint.1;
                // Split witnesses can share segments/subtrees; this owner
                // charge remains a conservative bound, not an RSS reading.
                bytes = bytes.saturating_add(footprint.2);
            }
        }
        bytes = bytes.saturating_add(intervals.saturating_mul(std::mem::size_of::<Source>() + 32));
        eprintln!(
            "nvn: packet source lineage requests={requests} unchanged_pairs={} admitted_ranges={} already_covered={} owner_intervals={intervals} owner_pairs={intervals} uniform_pairs={uniform} original_segments={segments} selected_trees={trees} owner_metadata_upper_bound_bytes={bytes}; immutable range witnesses, bounded original segments, no unrelated tree ownership",
            UNCHANGED.load(Relaxed),
            RANGES.load(Relaxed),
            COVERED.load(Relaxed),
        );
    }
}

impl Generation {
    fn covered(&self, range: &Range<u64>, observed: &Observed<'_>) -> Result<bool, Error> {
        match self.ranges.range(..=range.start).next_back() {
            Some((_, source)) if source.end >= range.end => source.lineage.covered(observed, range),
            _ => Ok(false),
        }
    }

    // True means this exact original pair already covers the request. No
    // source interval replacement or witness allocation is required.
    fn replace(&mut self, mut start: u64, mut source: Source) -> bool {
        let same = |a: &Source, b: &Source| a.lineage.same(&b.lineage);
        let map = &mut self.ranges;
        if map
            .range(..=start)
            .next_back()
            .is_some_and(|(_, old)| old.end >= source.end && same(old, &source))
        {
            return true;
        }
        let replaced: Vec<_> = Sources::query(map, &(start..source.end))
            .map(|(&start, source)| (start, source.clone()))
            .collect();
        for (old_start, old) in replaced {
            map.remove(&old_start);
            if old_start < start {
                map.insert(
                    old_start,
                    Source {
                        end: start,
                        ..old.clone()
                    },
                );
            }
            if old.end > source.end {
                map.insert(source.end, old);
            }
        }
        if let Some((&before, _)) = map
            .range(..start)
            .next_back()
            .filter(|(_, previous)| previous.end == start && same(previous, &source))
        {
            map.remove(&before);
            start = before;
        }
        if let Some(next) = map
            .get(&source.end)
            .filter(|next| same(next, &source))
            .cloned()
        {
            map.remove(&source.end);
            source.end = next.end;
        }
        map.insert(start, source);
        false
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
        let range = offset..offset + size;
        let current = Observed::new(
            self.span.serial,
            runtime.native_content_snapshot(self.span.serial)?,
            state.copies.versions(),
            state.copies.current(),
        )?;
        let mut facts = Vec::new();
        let mut count = 0;
        for (&start, source) in state.packet_sources.all_overlapping(&range) {
            let lo = start.max(offset);
            let hi = source.end.min(offset + size);
            source.lineage.each_segment(&(lo..hi), |start, size, original_native, original_copy| {
                count += 1;
                if facts.len() < 8 {
                    let native = current.native.version(start, size)?;
                    let copy = current.copies.version(start, size)?;
                    facts.push(format!("offset={start:#x} bytes={size} cut={:?} native-original-current={original_native}-{native} copy-original-current={original_copy}-{copy}", source.cut));
                }
                Ok(())
            })?;
        }
        if count > 8 {
            facts.push(format!("omitted={}", count - 8));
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
        let native = runtime.native_content_snapshot(self.span.serial)?;
        for range in ranges {
            let size = range.end.checked_sub(range.start).ok_or(Error::Argument)?;
            if size != 0 {
                self.range(range.start, size)?;
            }
        }
        let State {
            packet_sources,
            copies,
            ..
        } = &mut *state;
        let observed = Observed::new(
            self.span.serial,
            native,
            copies.versions(),
            copies.current(),
        )?;
        packet_sources.remember(cut, ranges, &observed)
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
        let current = Observed::new(
            self.span.serial,
            runtime.native_content_snapshot(self.span.serial)?,
            state.copies.versions(),
            state.copies.current(),
        )?;
        let mut admitted = Vec::new();
        for range in ranges {
            for (&start, source) in state.packet_sources.overlapping(cut, range) {
                let lo = start.max(range.start);
                let hi = source.end.min(range.end);
                source.lineage.admit(&current, lo..hi, &mut admitted)?;
            }
        }
        Ok(admitted)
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
