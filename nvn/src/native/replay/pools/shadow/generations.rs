//! Packet-owned GPU generations outlive current CPU source-proof validity.
use super::super::ownership::GenerationCut;
use super::*;
use crate::native::DeviceSession;
use crate::native::{asynchronous::CapturedInputPart, replay::coverage::Coverage};
use std::sync::Weak;

struct Part {
    range: Range<usize>,
    version: u64,
    bytes: Arc<Vec<u8>>,
    offset: usize,
}

pub(in crate::native) struct GpuGeneration {
    span: Span,
    original: Vec<(u64, u64, u64)>,
    copies: crate::native::range_versions::Versions,
    parts: Mutex<Arc<Vec<Part>>>,
}

/// Error-only metadata. These observations confer no source authority.
#[derive(Debug)]
#[allow(dead_code)]
pub(in crate::native) struct GpuGenerationFacts {
    original: Vec<(u64, u64, u64)>,
    original_copies: Vec<(u64, u64, u64)>,
    retained: Vec<(u64, u64, u64)>,
}

impl GpuGeneration {
    pub(in crate::native) fn diagnostic_coverage(
        &self,
        span: Span,
    ) -> Result<GpuGenerationFacts, Error> {
        let end = span.offset.checked_add(span.size).ok_or(Error::Argument)?;
        let original = self
            .original
            .iter()
            .filter_map(|&(offset, size, version)| {
                let lo = span.offset.max(offset);
                let hi = end.min(offset + size);
                (span.serial == self.span.serial && lo < hi).then(|| (lo, hi - lo, version))
            })
            .collect();
        let parts = self.parts.lock().map_err(|_| Error::Argument)?;
        let retained = parts
            .iter()
            .filter_map(|part| {
                let lo = span.offset.max(part.range.start as u64);
                let hi = end.min(part.range.end as u64);
                (span.serial == self.span.serial && lo < hi).then(|| (lo, hi - lo, part.version))
            })
            .collect();
        Ok(GpuGenerationFacts {
            original,
            original_copies: self.copies.segments(span.offset, span.size)?,
            retained,
        })
    }

    pub(in crate::native) fn retained_len(
        &self,
        sources: &mut std::collections::HashSet<usize>,
    ) -> usize {
        let parts = self.parts.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::size_of::<Self>()
            + self.copies.retained_len()
            + self.original.capacity() * std::mem::size_of::<(u64, u64, u64)>()
            + parts.capacity() * std::mem::size_of::<Part>()
            + parts
                .iter()
                .filter_map(|part| {
                    sources
                        .insert(Arc::as_ptr(&part.bytes) as usize)
                        .then_some(part.bytes.len())
                })
                .sum::<usize>()
    }

    fn publish(
        &self,
        range: &Range<usize>,
        versions: &[(Range<usize>, u64)],
        copies: &crate::native::range_versions::Versions,
        bytes: &[u8],
        payload: &mut Option<Arc<Vec<u8>>>,
    ) -> Result<(), Error> {
        let mut incoming = Vec::new();
        for (output, version) in versions {
            let first = self
                .original
                .partition_point(|&(offset, size, _)| offset + size <= output.start as u64);
            for &(offset, size, original) in self.original[first..]
                .iter()
                .take_while(|&&(offset, _, _)| offset < output.end as u64)
            {
                if original != *version {
                    continue;
                }
                let lo = (output.start as u64).max(offset);
                let hi = (output.end as u64).min(offset + size);
                // Body copies are not guest GPU writers. The same native
                // version after another command's seed is not the original
                // queued GPU generation; freeze and compare copy lineage too.
                for (start, size, copy) in copies.segments(lo, hi - lo)? {
                    for (start, size, original_copy) in self.copies.segments(start, size)? {
                        if copy == original_copy {
                            append(
                                &mut incoming,
                                Part {
                                    range: start as usize..(start + size) as usize,
                                    version: *version,
                                    bytes: payload
                                        .get_or_insert_with(|| Arc::new(bytes.to_vec()))
                                        .clone(),
                                    offset: start as usize - range.start,
                                },
                            );
                        }
                    }
                }
            }
        }
        if incoming.is_empty() {
            return Ok(());
        }
        let mut parts = self.parts.lock().map_err(|_| Error::Argument)?;
        // Merge the publication as one interval batch, not one full rescan per
        // page/version fragment. Exact original versions are uniform per part.
        let mut boundaries: Vec<_> = parts
            .iter()
            .chain(&incoming)
            .flat_map(|part| [part.range.start, part.range.end])
            .collect();
        boundaries.sort_unstable();
        boundaries.dedup();
        let (mut old_at, mut new_at) = (0, 0);
        let mut merged = Vec::new();
        for window in boundaries.windows(2) {
            let (lo, hi) = (window[0], window[1]);
            while old_at < parts.len() && parts[old_at].range.end <= lo {
                old_at += 1;
            }
            while new_at < incoming.len() && incoming[new_at].range.end <= lo {
                new_at += 1;
            }
            let selected = incoming
                .get(new_at)
                .filter(|part| part.range.start <= lo)
                .or_else(|| parts.get(old_at).filter(|part| part.range.start <= lo));
            if let Some(part) = selected {
                append(
                    &mut merged,
                    Part {
                        range: lo..hi,
                        version: part.version,
                        bytes: part.bytes.clone(),
                        offset: part.offset + lo - part.range.start,
                    },
                );
            }
        }
        *parts = Arc::new(merged);
        Ok(())
    }

    pub(in crate::native) fn inputs(
        &self,
        runtime: &DeviceSession,
        spans: &[Span],
    ) -> Result<Vec<CapturedInputPart>, Error> {
        // Carry one immutable publication root across the version check.
        // Until it passes, the query borrows candidate payloads and does not
        // clone an Arc for every retained fragment it examines.
        let parts = self.parts.lock().map_err(|_| Error::Argument)?.clone();
        let mut candidates = Vec::new();
        let mut ranges = Vec::new();
        let mut base = 0;
        for span in spans {
            if span.serial == self.span.serial {
                let first = parts.partition_point(|part| part.range.end as u64 <= span.offset);
                for part in parts[first..]
                    .iter()
                    .take_while(|part| (part.range.start as u64) < span.offset + span.size)
                {
                    let lo = span.offset.max(part.range.start as u64);
                    let hi = (span.offset + span.size).min(part.range.end as u64);
                    if lo < hi {
                        ranges.push((lo, hi - lo));
                        candidates.push((
                            part,
                            lo,
                            base + lo - span.offset..base + hi - span.offset,
                        ));
                    }
                }
            }
            base += span.size;
        }
        Ok(candidates
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &ranges)?)
            .filter_map(|((part, lo, output), version)| {
                (part.version == version).then(|| CapturedInputPart {
                    output,
                    bytes: part.bytes.clone(),
                    offset: part.offset + (lo as usize - part.range.start),
                    cpu_changed: false,
                    completed_gpu: true,
                })
            })
            .collect())
    }
}

impl Shadow {
    pub(in crate::native::replay::pools) fn capture_generation(
        &self,
        runtime: &DeviceSession,
    ) -> Result<GenerationCut, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        // Freeze CPU exclusions with the SAME pending/completed source cut.
        // A second owner walk can observe a newer writer after subscriptions
        // were taken, losing both CPU history and its paired GPU generation.
        let mut cut = GenerationCut {
            serial: self.span.serial,
            gpu: None,
            cpu_owned: self.span.cpu_address.map_or_else(Vec::new, |base| {
                state
                    .writers
                    .iter()
                    .map(|writer| {
                        (
                            base + writer.range.start as u64,
                            base + writer.range.end as u64,
                        )
                    })
                    .collect()
            }),
        };
        // A completed source is valid at this cut under its ORIGINAL CPU
        // proof. Freeze that immutable payload now, before a later CPU store
        // can invalidate current-source reuse. It is not live GPU ownership.
        // Completion cannot retire a writer between this payload capture and
        // the pending-writer subscription below: both use this Shadow lock.
        let completed = self.completed_generation_parts(runtime, &[self.span], &state)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut owned: Vec<_> = state
            .writers
            .iter()
            .map(|writer| writer.range.clone())
            .collect();
        union(&mut owned);
        if owned.is_empty() && completed.is_empty() {
            return Ok(cut);
        }
        // Validate the ORIGINAL writer proof at the packet's capture cut.
        // Later native writes may obsolete current-source reuse, but no store
        // already preceding this cut may be laundered into historical authority.
        if let BackingLease::Guest { memory, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            let mut observation = ::memory::CpuWriteObservation::default();
            let mut valid = Vec::new();
            for range in owned {
                let mut at = range.start;
                while at < range.end {
                    let page = self.page_start(at);
                    let Some(baseline) = state.pages.get(&page) else {
                        break;
                    };
                    let end = range.end.min(page + baseline.canonical.len());
                    if end <= at {
                        return Err(Error::Argument);
                    }
                    if let Some(proof) = &baseline.ownership_proof
                        && memory
                            .cpu_write_unchanged_observed(proof, &mut observation)
                            .map_err(|_| Error::Argument)?
                    {
                        valid.push(at..end);
                    }
                    at = end;
                }
            }
            owned = valid;
            union(&mut owned);
        }
        let mut parts = Vec::new();
        let mut covered = Coverage::new(Vec::new());
        let completed_ranges: Vec<_> = completed
            .iter()
            .map(|(part, _)| (part.output.start, part.output.end - part.output.start))
            .collect();
        for ((part, version), current) in completed
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &completed_ranges)?)
        {
            if current != version {
                continue;
            }
            // Completed envelopes are newest first and may overlap. Keep
            // their exact retained versions without duplicating map entries.
            let start = part.output.start;
            covered.claim(part.output, |piece| {
                parts.push(Part {
                    offset: part.offset + (piece.start - start) as usize,
                    range: piece.start as usize..piece.end as usize,
                    version,
                    bytes: part.bytes.clone(),
                });
            });
        }
        parts.sort_unstable_by_key(|part| part.range.start);
        owned.extend(
            covered
                .into_ranges()
                .into_iter()
                .map(|range| range.start as usize..range.end as usize),
        );
        union(&mut owned);
        let ranges: Vec<_> = owned
            .iter()
            .map(|range| (range.start as u64, range.len() as u64))
            .collect();
        let original = runtime.native_content_segments(self.span.serial, &ranges)?;
        if original.is_empty() {
            return Ok(cut);
        }
        let generation = Arc::new(GpuGeneration {
            span: self.span,
            original,
            copies: state.copies.snapshot(),
            parts: Mutex::new(Arc::new(parts)),
        });
        state
            .generations
            .retain(|generation| generation.strong_count() != 0);
        state.generations.push(Arc::downgrade(&generation));
        cut.gpu = Some(generation);
        Ok(cut)
    }

    pub(super) fn retain_packet_generations(
        &self,
        state: &mut State,
        publication: u64,
        range: &Range<usize>,
        bytes: &[u8],
        payload: &mut Option<Arc<Vec<u8>>>,
    ) -> Result<(), Error> {
        state
            .generations
            .retain(|generation| generation.strong_count() != 0);
        let generations: Vec<_> = state.generations.iter().filter_map(Weak::upgrade).collect();
        if generations.is_empty() {
            return Ok(());
        }
        let publication = state
            .publications
            .get(&publication)
            .ok_or(Error::Argument)?;
        for generation in generations {
            generation.publish(
                range,
                &publication.output_versions,
                &publication.output_copies,
                bytes,
                payload,
            )?;
        }
        Ok(())
    }
}

fn append(parts: &mut Vec<Part>, part: Part) {
    if let Some(last) = parts.last_mut()
        && last.range.end == part.range.start
        && last.version == part.version
        && Arc::ptr_eq(&last.bytes, &part.bytes)
        && last.offset + last.range.len() == part.offset
    {
        last.range.end = part.range.end;
    } else {
        parts.push(part);
    }
}
