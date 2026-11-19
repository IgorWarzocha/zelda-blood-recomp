//! Immutable queued CPU bytes feed a disjoint image without a mutable pool seed.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::CapturedInputPart;
use std::sync::Arc;

pub(super) enum Selection {
    Unavailable,
    Seed(Input),
    Copied,
}

pub(super) struct Input {
    pub range: Range,
    pub binding: (u64, u64, u64),
    pub mapping: u64,
    pub copies: Vec<CapturedInputPart>,
}

impl Executor {
    pub(super) fn immutable_texture_source(
        &mut self,
        runtime: &DeviceSession,
        image: u64,
        copy: v::BufferImageCopy,
        ranges: &[(u64, u64)],
        mapping: u64,
        transients: &mut Vec<u64>,
    ) -> Result<Selection, Error> {
        // The caller has already admitted the destination and proved its full
        // image-allocation aliases disjoint from every source texel. Restrict
        // this route to one logical source so fallback keeps seed/alias order.
        if mapping != runtime.pool_catalog()?.mapping_generation() {
            report(5, 0, 0, 0);
            return Ok(Selection::Unavailable);
        }
        let [(address, size)] = ranges else {
            report(2, 0, 0, 0);
            return Ok(Selection::Unavailable);
        };
        if runtime.gpu_contiguous(*address)?.size < *size {
            report(2, 0, 0, 0);
            return Ok(Selection::Unavailable);
        }
        if self
            .command_cursor
            .is_some_and(|command| self.native_pointer_reads.contains_command(command))
        {
            report(3, 0, 0, 0);
            return Ok(Selection::Unavailable);
        }
        let range = Range {
            address: *address,
            size: *size,
        };
        let binding = self.range(runtime, range)?;
        if binding.2 != *size {
            return Err(
                Error::Argument.context("immutable texture source admission changed extent")
            );
        }
        let plan = self.queued_input_plan(runtime, range)?;
        if mapping != runtime.pool_catalog()?.mapping_generation() {
            report(5, 0, 0, 0);
            return Ok(Selection::Unavailable);
        }
        // No live/native complement or completed-GPU fallback is admitted here.
        // Fragmented original CPU captures are fine only with exact full coverage.
        let mut end = 0;
        let complete = plan.gpu.is_empty()
            && plan.owners.is_empty()
            && plan.copies.iter().all(|part| {
                let valid = !part.completed_gpu
                    && part.output.start == end
                    && part.output.end > end
                    && part.output.end <= *size;
                end = part.output.end;
                valid
            })
            && end == *size
            && end != 0;
        if !complete {
            report(1, 0, 0, 0);
            return Ok(Selection::Seed(Input {
                range,
                binding,
                mapping,
                copies: plan.copies,
            }));
        }
        // Source materialization begins only after complete authority is known.
        // Cache eviction puts IDs in transients, retained through actual reads.
        let parts = self.immutable_texture_parts(&plan.copies, transients)?;
        if mapping != runtime.pool_catalog()?.mapping_generation() {
            report(5, 0, 0, 0);
            return Ok(Selection::Unavailable);
        }
        if let Some(regions) = self
            .gpu
            .copy_buffer_parts_to_texture(image, copy, &parts)
            .map_err(Error::Renderer)?
        {
            report(0, *size, parts.len(), regions);
            return Ok(Selection::Copied);
        }
        // No image command has recorded on this alignment fallback. Consume the
        // original admitted plan once, at the old seed position in the caller.
        report(4, 0, 0, 0);
        Ok(Selection::Seed(Input {
            range,
            binding,
            mapping,
            copies: plan.copies,
        }))
    }

    fn immutable_texture_parts(
        &mut self,
        inputs: &[CapturedInputPart],
        transients: &mut Vec<u64>,
    ) -> Result<Vec<(u64, u64, u64)>, Error> {
        let mut sources: Vec<(&Arc<Vec<u8>>, usize, usize)> = Vec::new();
        for part in inputs {
            let size = usize::try_from(part.output.end - part.output.start)
                .map_err(|_| Error::Argument)?;
            let end = part
                .offset
                .checked_add(size)
                .filter(|end| *end <= part.bytes.len())
                .ok_or(Error::Argument)?;
            if let Some((bytes, _, previous_end)) = sources.last_mut()
                && Arc::ptr_eq(*bytes, &part.bytes)
                && *previous_end == part.offset
            {
                // Exact adjacent slices of one immutable owner can be fed once.
                // CPU-delta flags were used by the admitted plan, never merged
                // into new pool, packet or canonical authority here.
                *previous_end = end;
            } else {
                sources.push((&part.bytes, part.offset, end));
            }
        }
        let mut parts: Vec<(u64, u64, u64)> = Vec::new();
        for (bytes, start, end) in sources {
            for (_, buffer, offset, size) in
                self.immutable_source_chunks(bytes, start, end - start, transients)?
            {
                if let Some(previous) = parts.last_mut()
                    && previous.0 == buffer
                    && previous.1.checked_add(previous.2) == Some(offset)
                {
                    previous.2 = previous.2.checked_add(size).ok_or(Error::Argument)?;
                } else {
                    parts.push((buffer, offset, size));
                }
            }
        }
        Ok(parts)
    }
}

fn report(reason: usize, bytes: u64, chunks: usize, regions: usize) {
    static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    static CHUNKS: AtomicU64 = AtomicU64::new(0);
    static REGIONS: AtomicU64 = AtomicU64::new(0);
    let first = COUNTS[reason].fetch_add(1, Ordering::Relaxed) == 0;
    BYTES.fetch_add(bytes, Ordering::Relaxed);
    CHUNKS.fetch_add(chunks as u64, Ordering::Relaxed);
    REGIONS.fetch_add(regions as u64, Ordering::Relaxed);
    let attempts = ATTEMPTS.fetch_add(1, Ordering::Relaxed) + 1;
    if first || (attempts.is_power_of_two() && attempts <= 65536) {
        eprintln!(
            "nvn: immutable texture inputs attempts={attempts} selected={} selected_bytes={} source_chunks={} image_regions={} seed_calls_bypassed={} authority_fallbacks={} geometry_fallbacks={} scalar_fallbacks={} alignment_fallbacks={} mapping_fallbacks={}; complete original CPU source and disjoint image, grouped copies recorded, no pool or packet-source grant, no completion inferred",
            COUNTS[0].load(Ordering::Relaxed),
            BYTES.load(Ordering::Relaxed),
            CHUNKS.load(Ordering::Relaxed),
            REGIONS.load(Ordering::Relaxed),
            COUNTS[0].load(Ordering::Relaxed),
            COUNTS[1].load(Ordering::Relaxed),
            COUNTS[2].load(Ordering::Relaxed),
            COUNTS[3].load(Ordering::Relaxed),
            COUNTS[4].load(Ordering::Relaxed),
            COUNTS[5].load(Ordering::Relaxed),
        );
    }
}
