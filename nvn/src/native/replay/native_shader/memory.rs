//! Source-proven global consumers and exact per-interval native permissions.
use super::*;

impl Executor {
    pub(super) fn native_global_spans(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        source: [u8; 32],
        analysis: &n::Analysis,
        uses: &mut Vec<vk::NativeBufferUse>,
        written: &mut Vec<(u64, u64, u64)>,
        spans: &mut Vec<n::MemorySpan>,
        diagnostic_constants: &mut crate::native::frame_dump::physical::Constants,
        transients: &mut Vec<u64>,
    ) -> Result<u32, Error> {
        let info = analysis.program;
        let stage = info.stage.nvn_index();
        let bound = self.ssbos[stage][..usize::from(info.driver.storage_buffers)]
            .iter()
            .chain(&self.ubos[stage][..usize::from(info.driver.uniform_buffers)]);
        let (bound_ranges, bound_bytes) = bound
            .filter(|range| range.address != 0 && range.size != 0)
            .fold((0u64, 0u64), |(count, bytes), range| {
                (count + 1, bytes.saturating_add(range.size))
            });
        let roots = runtime.queued_native_roots(serial, stage)?;
        let mut unresolved = analysis.unresolved_global_access;
        for root in &roots {
            if root.range.is_none() || !(root.captured_cpu || root.declared) {
                unresolved |= root.access;
            }
        }
        if roots.is_empty()
            && (!analysis.global_roots.is_empty() || !analysis.indexed_global_roots.is_empty())
        {
            unresolved |= analysis.global_access;
        }
        if analysis.global_access != 0 {
            let storage_count = usize::from(info.driver.storage_buffers);
            let uniform_count = usize::from(info.driver.uniform_buffers);
            let mut ranges: Vec<_> = self.ssbos[stage][..storage_count]
                .iter()
                .chain(&self.ubos[stage][..uniform_count])
                .copied()
                .filter(|_| unresolved != 0)
                .map(|range| (range, unresolved))
                .collect();
            ranges.extend(
                roots
                    .into_iter()
                    .filter(|root| root.captured_cpu || root.declared)
                    .filter_map(|root| root.range.map(|range| (range, root.access))),
            );
            for (range, access) in ranges {
                if range.address == 0 || range.size == 0 {
                    continue;
                }
                if runtime.captured_storage_failure(range)?.is_some() {
                    continue;
                }
                let mapping = match runtime.gpu_spans(range.address, range.size) {
                    Ok(mapping) => mapping,
                    Err(error) if unavailable_memory(&error) => continue,
                    Err(error) => return Err(error),
                };
                let mut guest = range.address;
                for mapping in mapping {
                    let binding = self.range_with_queued_inputs(
                        runtime,
                        Range {
                            address: guest,
                            size: mapping.size,
                        },
                        transients,
                    )?;
                    let write = access & n::ACCESS_WRITE != 0;
                    let physical = self.native_use(binding, write, info.stage, uses)?;
                    diagnostic_constants.memory_source(physical, binding);
                    spans.push(n::MemorySpan {
                        guest,
                        physical,
                        bytes: binding.2,
                        access,
                    });
                    if write {
                        written.push(binding);
                    }
                    guest = guest.checked_add(mapping.size).ok_or(Error::Argument)?;
                }
            }
        }
        images::record_buffer_admission(
            source,
            serial,
            analysis.global_access,
            unresolved,
            bound_ranges,
            bound_bytes,
            written.len() as u64,
            written
                .iter()
                .fold(0u64, |bytes, binding| bytes.saturating_add(binding.2)),
        );
        Ok(unresolved)
    }
}

pub(super) fn normalize_spans(spans: &mut Vec<n::MemorySpan>) -> Result<(), Error> {
    spans.sort_by_key(|span| span.guest);
    let mut out: Vec<n::MemorySpan> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if let Some(last) = out.last_mut() {
            let end = last.guest.checked_add(last.bytes).ok_or(Error::Argument)?;
            if span.guest <= end {
                let expected = last
                    .physical
                    .checked_add(span.guest - last.guest)
                    .ok_or(Error::Argument)?;
                if expected != span.physical {
                    if span.guest == end {
                        out.push(span);
                        continue;
                    }
                    return Err(Error::Unsupported("one native operation aliases a guest interval through distinct physical owners".into()));
                }
                last.bytes = end.max(span.guest.checked_add(span.bytes).ok_or(Error::Argument)?)
                    - last.guest;
                last.access |= span.access;
                continue;
            }
        }
        out.push(span);
    }
    *spans = out;
    Ok(())
}
