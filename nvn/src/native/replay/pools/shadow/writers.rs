//! Resident GPU dirtiness outlives a physical prefix. Only a frozen publication
//! acquires immutable staging and may later release canonical ownership.
use super::writer_ledger::Plane;
use super::{Error, Publication, ReplayEpoch, Shadow, Span, union};
use crate::native::DeviceSession;
use std::ops::Range;

impl Shadow {
    pub(in crate::native::replay) fn pending_cpu_read(
        &self,
        spans: &[Span],
    ) -> Result<(bool, Option<ReplayEpoch>), Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut snapshot = false;
        let mut frozen = None;
        let mut frozen_ranges = Vec::new();
        for range in spans.iter().filter_map(|s| self.writer_range(s)) {
            snapshot |= state.writers.authority.ranges(Plane::Live).overlaps(&range);
            frozen_ranges.extend(
                state
                    .writers
                    .authority
                    .ranges(Plane::Frozen)
                    .intersections(&range),
            );
        }
        for index in state.writers.matching(frozen_ranges) {
            let writer = state.writers.get(index);
            if let Some(id) = writer.publication {
                let epoch = state
                    .publications
                    .get(&id)
                    .ok_or(Error::Argument)?
                    .epoch
                    .ok_or_else(|| {
                        Error::Argument
                            .context("replay encountered unfinished synchronous buffer publication")
                    })?;
                frozen = Some(frozen.map_or(
                    epoch,
                    |old: ReplayEpoch| {
                        if old.0 >= epoch.0 { old } else { epoch }
                    },
                ));
            }
        }
        Ok((snapshot, frozen))
    }

    pub(in crate::native::replay::pools) fn publication_span(
        &self,
        writer: u64,
    ) -> Result<crate::native::virtual_pool::Span, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let range = &state
            .publications
            .get(&writer)
            .ok_or(Error::Argument)?
            .range;
        Ok(crate::native::virtual_pool::Span {
            offset: range.start as u64,
            size: range.len() as u64,
            cpu_address: self.span.cpu_address.map(|base| base + range.start as u64),
            ..self.span
        })
    }

    pub(in crate::native::replay) fn dirty_ranges(&self) -> Result<Vec<Range<usize>>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        Ok(state
            .writers
            .authority
            .ranges(Plane::Live)
            .as_slice()
            .to_vec())
    }

    pub(in crate::native::replay) fn dirty_ranges_in(
        &self,
        requested: &[Range<usize>],
    ) -> Result<Vec<Range<usize>>, Error> {
        self.select_dirty_ranges(requested, None)?
            .ok_or(Error::Argument)
    }

    /// A joined readback cannot consume a frozen snapshot or an unrelated
    /// open recording. A sealed predecessor is ordered by the same body
    /// submission chain, whether the driver has accepted it yet or not.
    pub(in crate::native::replay::pools) fn joinable_dirty_ranges(
        &self,
        requested: &[Range<usize>],
        tail: vk::Recorded,
    ) -> Result<Option<Vec<Range<usize>>>, Error> {
        self.select_dirty_ranges(requested, Some(tail))
    }

    fn select_dirty_ranges(
        &self,
        requested: &[Range<usize>],
        tail: Option<vk::Recorded>,
    ) -> Result<Option<Vec<Range<usize>>>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let writers = &state.writers;
        let mut ranges = Vec::new();
        let mut rejected = false;
        for request in requested.iter().filter(|range| !range.is_empty()) {
            if tail.is_none() {
                ranges.extend(writers.authority.ranges(Plane::Live).intersections(request));
                continue;
            }
            writers.visit_overlapping(request.clone(), |writer| {
                if let Some(tail) = tail
                    && (writer.publication.is_some()
                        || !tail.covers(writer.recorded)
                        || (!writer.sealed && !tail.same_body(writer.recorded)))
                {
                    rejected = true;
                    return;
                }
                if writer.publication.is_none() {
                    ranges.push(
                        request.start.max(writer.range.start)..request.end.min(writer.range.end),
                    );
                }
            });
        }
        if rejected {
            return Ok(None);
        }
        // Overlapping requests and producers may name the same bytes. Publish
        // their exact union once, keeping frozen tickets out of this new cut.
        union(&mut ranges);
        Ok(Some(ranges))
    }

    pub(in crate::native::replay::pools) fn freeze(
        &self,
        runtime: &DeviceSession,
        range: Range<usize>,
        recorded: vk::Recorded,
    ) -> Result<u64, Error> {
        let epoch = if runtime.phase.recording() || runtime.phase.deferred() {
            Some(runtime.active_replay_epoch()?)
        } else {
            None
        };
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        state.next_publication = state
            .next_publication
            .checked_add(1)
            .ok_or(Error::Argument)?;
        let id = state.next_publication;
        // Capture content lineage at the ordered readback, not completion:
        // another job may record a newer producer before this payload retires.
        let mut output_ranges = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let remaining = ::memory::PAGE_SIZE as usize
                - (self.span.cpu_address.unwrap_or(0) as usize + at) % ::memory::PAGE_SIZE as usize;
            let end = range.end.min(at + remaining);
            output_ranges.push(at..end);
            at = end;
        }
        let queries: Vec<_> = output_ranges
            .iter()
            .map(|r| (r.start as u64, r.len() as u64))
            .collect();
        let output_versions = runtime
            .native_content_segments(self.span.serial, &queries)?
            .into_iter()
            .map(|(offset, size, version)| (offset as usize..(offset + size) as usize, version))
            .collect();
        let covered = state.writers.freeze(&range, id)?;
        if !covered {
            return Err(Error::Argument);
        }
        // Keep each old producer's seal/submit phase: freezing a copy must not
        // turn already GPU-owned bytes into CPU-upload inputs in its prologue.
        let seeded_inputs = Self::take_seeded_inputs(&mut state, &range);
        let output_copies = state.copies.snapshot();
        state.unsubmitted_publications.insert(id);
        state.publications.insert(
            id,
            Publication {
                range,
                epoch,
                recorded,
                submitted: false,
                seeded_inputs,
                output_versions,
                output_copies,
                resident_overwrites: Vec::new(),
            },
        );
        Ok(id)
    }
}
