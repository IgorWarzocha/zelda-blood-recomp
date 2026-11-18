//! Resident GPU dirtiness outlives a physical prefix. Only a frozen publication
//! acquires immutable staging and may later release canonical ownership.
use super::{Error, Publication, ReplayEpoch, Runtime, Shadow, Span, State, Writer, union};
use std::ops::Range;

impl Shadow {
    pub(in crate::native::replay) fn pending_cpu_read(
        &self,
        spans: &[Span],
    ) -> Result<(bool, Option<ReplayEpoch>), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut snapshot = false;
        let mut frozen = None;
        let matches = self.matching_writers(&mut state, spans);
        for index in matches {
            let writer = &state.writers[index];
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
            } else {
                snapshot = true;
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
        let mut ranges = state
            .writers
            .iter()
            .filter(|w| w.publication.is_none())
            .map(|w| w.range.clone())
            .collect();
        union(&mut ranges);
        Ok(ranges)
    }

    pub(in crate::native::replay) fn dirty_ranges_in(
        &self,
        requested: &[Range<usize>],
    ) -> Result<Vec<Range<usize>>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let State {
            writers,
            writer_index,
            ..
        } = &mut *state;
        let mut ranges = Vec::new();
        for request in requested.iter().filter(|range| !range.is_empty()) {
            for writer in writer_index.overlapping(writers, request.clone()) {
                if writer.publication.is_none() {
                    ranges.push(
                        request.start.max(writer.range.start)..request.end.min(writer.range.end),
                    );
                }
            }
        }
        // Overlapping requests and producers may name the same bytes. Publish
        // their exact union once, keeping frozen tickets out of this new cut.
        union(&mut ranges);
        Ok(ranges)
    }

    pub(in crate::native::replay::pools) fn freeze(
        &self,
        runtime: &Runtime,
        range: Range<usize>,
        recorded: vk::Recorded,
    ) -> Result<u64, Error> {
        let epoch = if runtime.replay_recording || runtime.defer_canonical_publication {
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
        let mut writers = Vec::new();
        let mut covered = false;
        for writer in std::mem::take(&mut state.writers) {
            let lo = range.start.max(writer.range.start);
            let hi = range.end.min(writer.range.end);
            if writer.publication.is_some() || lo >= hi {
                writers.push(writer);
                continue;
            }
            covered = true;
            if writer.range.start < lo {
                writers.push(Writer {
                    range: writer.range.start..lo,
                    ..writer.clone()
                });
            }
            writers.push(Writer {
                range: lo..hi,
                publication: Some(id),
                ..writer.clone()
            });
            if hi < writer.range.end {
                writers.push(Writer {
                    range: hi..writer.range.end,
                    ..writer
                });
            }
        }
        state.writers = writers;
        state.writer_index.invalidate();
        if !covered {
            return Err(Error::Argument);
        }
        // Keep each old producer's seal/submit phase: freezing a copy must not
        // turn already GPU-owned bytes into CPU-upload inputs in its prologue.
        let seeded_inputs = Self::take_seeded_inputs(&mut state, &range);
        let output_copies = state.copies.snapshot();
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

pub(super) fn coalesce_submitted(state: &mut State) {
    let (mut resident, mut others): (Vec<_>, Vec<_>) = std::mem::take(&mut state.writers)
        .into_iter()
        .partition(|w| w.submitted && w.publication.is_none());
    resident.sort_unstable_by_key(|w| w.range.start);
    let mut merged: Vec<Writer> = Vec::new();
    for writer in resident {
        if let Some(last) = merged
            .last_mut()
            .filter(|last| writer.range.start <= last.range.end)
        {
            last.range.end = last.range.end.max(writer.range.end);
            if writer.epoch.0 > last.epoch.0 {
                last.epoch = writer.epoch;
            }
        } else {
            merged.push(writer);
        }
    }
    others.extend(merged);
    state.writers = others;
    state.writer_index.invalidate();
}
