//! Immutable CPU slices and ordered GPU intervals, never descriptor-sized masks.
use super::{Error, Executor, Range, Runtime};
use crate::native::asynchronous::CapturedInputPart;
mod admission;
mod cache;
mod chunks;
mod generations;
mod plan;
mod values;
pub(super) use cache::Cache;
use cache::{Key, Source};
use plan::Plan;

impl Executor {
    /// None retains the real pool binding when no queued CPU bytes remain.
    /// Return the actual selection branch with the binding for immutable fault
    /// context; do not reconstruct this from later live ownership metadata.
    /// Only readonly resources without a same-operation writable alias enter.
    pub(super) fn readonly_storage_snapshot(
        &mut self,
        runtime: &Runtime,
        mut range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(Option<(u64, u64, u64)>, &'static str), Error> {
        if range.size == 0 {
            range.size = runtime.gpu_contiguous(range.address)?.size;
        }
        let (captured, covered) =
            runtime.captured_input_parts_with_coverage(range.address, range.size)?;
        let plan = self.queued_input_plan(runtime, range)?;
        if captured.is_empty() && plan.copies.is_empty() {
            self.readonly_storage.gpu_only += 1;
            return Ok((
                None,
                if covered {
                    "pool-all-queued-cpu-bytes-invalidated"
                } else {
                    "pool-missing-queued-cpu-capture"
                },
            ));
        }
        if plan.copies.is_empty() {
            self.readonly_storage.gpu_only += 1;
            return Ok((None, "pool-queued-cpu-bytes-gpu-owned"));
        }
        self.compose_queued_input(runtime, range, plan, transients)
            .map(|binding| (Some(binding), "queued-private-view"))
    }

    pub(super) fn queued_uniform_input(
        &mut self,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        let plan = self.queued_input_plan(runtime, range)?;
        // A private offset-zero binding also preserves Vulkan UBO alignment for
        // guest offsets which need not meet this device's uniform alignment.
        self.compose_queued_input(runtime, range, plan, transients)
    }

    fn compose_queued_input(
        &mut self,
        runtime: &Runtime,
        range: Range,
        plan: Plan,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        if let [part] = plan.copies.as_slice() {
            if part.output == (0..range.size) {
                let id = self.queued_source_buffer(part, transients)?;
                return Ok((id, 0, range.size));
            }
        }

        let (plan, sources) = self.admit_queued_sources(runtime, range, plan)?;

        let key = if plan.gpu_fully_owned() {
            let spans = runtime.gpu_spans(range.address, range.size)?;
            let versions = spans
                .into_iter()
                .map(|s| {
                    Ok((
                        s.serial,
                        s.offset,
                        s.size,
                        runtime.texture_source_version(s.serial, s.offset, s.size)?,
                    ))
                })
                .collect::<Result<Vec<_>, Error>>()?;
            Some(Key::Mixed {
                address: range.address,
                size: range.size,
                cpu: plan.copies.iter().map(Source::from_part).collect(),
                // Actual buffers/offsets matter after ownership materialization.
                gpu: sources
                    .iter()
                    .map(|(output, binding)| (output.clone(), *binding))
                    .collect(),
                versions,
                owners: plan.owners.clone(),
            })
        } else {
            None
        };
        if let Some(key) = &key {
            if let Some(id) = self.readonly_storage.get(key, transients) {
                return Ok((id, 0, range.size));
            }
        }

        let id = self.id()?;
        self.gpu
            .create_buffer(id, range.size.max(16))
            .map_err(Error::Renderer)?;
        // Every destination byte comes from an exact immutable CPU slice or a
        // real ordered GPU source. No zero-filled holes or canonical recapture.
        let mut pieces = Vec::new();
        for part in &plan.copies {
            for (relative, source, offset, size) in self.queued_source_chunks(part, transients)? {
                pieces.push((
                    source,
                    offset,
                    part.output
                        .start
                        .checked_add(relative)
                        .ok_or(Error::Argument)?,
                    size,
                ));
            }
        }
        for (output, (source, offset, size)) in sources {
            pieces.push((source, offset, output.start, size));
        }
        pieces.sort_unstable_by_key(|piece| piece.2);
        self.gpu
            .copy_buffer_pack(id, &pieces, true)
            .map_err(Error::Renderer)?;
        self.readonly_storage.compositions += 1;
        if let Some(key) = key {
            self.readonly_storage
                .insert(key, id, range.size, transients);
        } else {
            // A CPU-visible/non-owned GPU complement has no stable writer
            // witness. Compose honestly; never promote its live bytes to a hit.
            self.readonly_storage.uncached += 1;
            transients.push(id);
        }
        Ok((id, 0, range.size))
    }

    pub(super) fn queued_source_buffer(
        &mut self,
        part: &CapturedInputPart,
        transients: &mut Vec<u64>,
    ) -> Result<u64, Error> {
        let source = Source::from_part(part);
        let key = Key::Source(source.clone());
        if let Some(id) = self.readonly_storage.get(&key, transients) {
            return Ok(id);
        }
        let id = self.id()?;
        let end = source
            .offset
            .checked_add(source.size)
            .ok_or(Error::Argument)?;
        if source.size > chunks::CHUNK {
            // A new capture identity need not mean new bytes. Reuse the same
            // content-checked chunks as mixed compositions, retaining a real
            // offset-zero destination for this immutable source identity.
            let pieces = self
                .queued_source_chunks(part, transients)?
                .into_iter()
                .map(|(relative, buffer, offset, size)| (buffer, offset, relative, size))
                .collect::<Vec<_>>();
            self.gpu
                .create_buffer(id, (source.size as u64).max(16))
                .map_err(Error::Renderer)?;
            self.gpu
                .copy_buffer_pack(id, &pieces, true)
                .map_err(Error::Renderer)?;
            self.readonly_storage.compositions += 1;
        } else {
            self.gpu
                .create_snapshot_buffer(
                    id,
                    part.bytes.get(source.offset..end).ok_or(Error::Argument)?,
                )
                .map_err(Error::Renderer)?;
            self.readonly_storage.uploads += 1;
            self.readonly_storage.upload_bytes += source.size as u64;
        }
        self.readonly_storage
            .insert(key, id, source.size as u64, transients);
        Ok(id)
    }

    pub(super) fn queued_pool_inputs(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Vec<CapturedInputPart>, Error> {
        Ok(self.queued_input_plan(runtime, range)?.copies)
    }

    pub(super) fn queued_candidate_available(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<bool, Error> {
        Ok(self.queued_input_plan(runtime, range)?.gpu_fully_owned())
    }

    pub(super) fn queued_candidate_coverage(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<(bool, [u64; 3], Vec<CapturedInputPart>), Error> {
        let plan = self.queued_input_plan(runtime, range)?;
        let mut bytes = [0; 3];
        for part in &plan.copies {
            bytes[usize::from(part.completed_gpu)] += part.output.end - part.output.start;
        }
        bytes[2] = plan.gpu.iter().map(|r| r.end - r.start).sum();
        Ok((plan.gpu_fully_owned(), bytes, plan.copies))
    }
}
