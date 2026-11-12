//! Private native GPU storage per physical backing; CPU arenas are not GPU lifetime.
use super::{Error, Executor, Range, Runtime};
use std::sync::Arc;
mod inputs;
mod registry;
pub(super) use registry::Registry;
mod shadow;
mod storage;
mod writeback;
use shadow::Shadow;
pub(in crate::native) use writeback::{BufferWriteback, RecordedBufferWriteback};

pub(super) use storage::Pool;

impl Executor {
    /// Keep GPU output resident. A real CPU/guest-release boundary freezes one
    /// immutable snapshot of the coalesced final version, not one per operation.
    pub(super) fn record_buffer_writes(
        &mut self,
        runtime: &Runtime,
        ranges: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        self.pools.ensure_healthy(runtime)?;
        let mut owners = std::collections::HashMap::<u64, Vec<std::ops::Range<usize>>>::new();
        for &(id, offset, size) in ranges {
            if size == 0 {
                continue;
            }
            let pool = self.pools.by_id(id).ok_or(Error::Object(id))?;
            let end = offset
                .checked_add(size)
                .filter(|end| *end <= pool.shadow.span.size)
                .ok_or(Error::Argument)?;
            owners.entry(id).or_default().push(
                usize::try_from(offset).map_err(|_| Error::Argument)?
                    ..usize::try_from(end).map_err(|_| Error::Argument)?,
            );
        }
        if ranges.is_empty() {
            return Ok(());
        }
        let recorded = self.gpu.recorded().ok_or(Error::Argument)?;
        let epoch = runtime.active_replay_epoch()?;
        let producer = self.producer_fact(runtime);
        for (id, mut spans) in owners {
            let pool = self.pools.by_id(id).ok_or(Error::Object(id))?;
            shadow::union(&mut spans);
            let invalidated: Vec<_> = spans
                .iter()
                .map(|range| (range.start as u64, range.len() as u64))
                .collect();
            runtime.invalidate_gpu_uniform_ranges(
                pool.shadow.span.serial,
                &invalidated,
                producer.clone(),
            )?;
            for range in spans {
                let mut guarded = pool.shadow.span;
                guarded.cpu_address = guarded.cpu_address.map(|base| base + range.start as u64);
                guarded.offset = range.start as u64;
                guarded.size = range.len() as u64;
                runtime.arm_native_gpu_span(guarded)?;
                pool.shadow.record_writer(
                    range.start as u64,
                    range.len() as u64,
                    recorded,
                    epoch,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn snapshot_buffer_writes(
        &mut self,
        include_device_only: bool,
    ) -> Result<(), Error> {
        let mut pending = Vec::new();
        let mut canonical = Vec::new();
        for pool in self.pools.values() {
            let dirty = pool.shadow.dirty_ranges()?;
            let ranges = if !include_device_only
                && (pool.shadow.span.cpu_address.is_none() || pool.shadow.native_guarded()?)
            {
                let mut requested = Vec::new();
                for span in self
                    .cpu_buffer_reads
                    .iter()
                    .filter(|span| span.serial == pool.shadow.span.serial)
                {
                    let start = usize::try_from(span.offset).map_err(|_| Error::Argument)?;
                    let end =
                        usize::try_from(span.offset.checked_add(span.size).ok_or(Error::Argument)?)
                            .map_err(|_| Error::Argument)?;
                    for range in &dirty {
                        let lo = start.max(range.start);
                        let hi = end.min(range.end);
                        if lo < hi {
                            requested.push(lo..hi);
                        }
                    }
                }
                shadow::union(&mut requested);
                requested
            } else {
                dirty
            };
            for range in ranges {
                if pool.shadow.canonical {
                    canonical.push((pool.id, pool.shadow.clone(), range));
                    continue;
                }
                // Each immutable allocation is bounded; large releases use
                // several copies before any later writing body can be admitted.
                let mut lo = range.start;
                while lo < range.end {
                    let hi = range.end.min(lo.saturating_add(32 * 1024 * 1024));
                    pending.push((pool.id, pool.shadow.clone(), lo..hi));
                    lo = hi;
                }
            }
        }
        if !canonical.is_empty() {
            self.record_canonical_buffer_release(canonical)?;
        }
        let mut batch = Vec::new();
        let mut bytes = 0u64;
        for item in pending {
            let size = item.2.len() as u64;
            if bytes + size > 32 * 1024 * 1024 && !batch.is_empty() {
                self.record_buffer_snapshot(std::mem::take(&mut batch), bytes)?;
                bytes = 0;
            }
            bytes += size;
            batch.push(item);
        }
        if !batch.is_empty() {
            self.record_buffer_snapshot(batch, bytes)?;
        }
        Ok(())
    }

    fn record_buffer_snapshot(
        &mut self,
        pending: Vec<(u64, Arc<Shadow>, std::ops::Range<usize>)>,
        bytes: u64,
    ) -> Result<(), Error> {
        let requests: Vec<_> = pending
            .iter()
            .map(|(id, _, range)| vk::BufferReadback {
                buffer: *id,
                offset: range.start as u64,
                size: range.len() as u64,
            })
            .collect();
        let ticket = self
            .gpu
            .record_buffer_readbacks(&requests)
            .map_err(Error::Renderer)?;
        let recorded = ticket.recorded();
        let destinations = pending
            .into_iter()
            .map(|(_, shadow, range)| {
                let writer = shadow.freeze(range, recorded)?;
                Ok(writeback::Destination { shadow, writer })
            })
            .collect::<Result<_, Error>>()?;
        self.recorded_buffer_writebacks.push(writeback::Writeback {
            ticket: writeback::RecordedTicket::Snapshot(ticket),
            destinations,
            bytes,
        });
        Ok(())
    }

    fn record_canonical_buffer_release(
        &mut self,
        pending: Vec<(u64, Arc<Shadow>, std::ops::Range<usize>)>,
    ) -> Result<(), Error> {
        let requests: Vec<_> = pending
            .iter()
            .map(|(id, _, range)| vk::BufferReadback {
                buffer: *id,
                offset: range.start as u64,
                size: range.len() as u64,
            })
            .collect();
        let recorded = self
            .gpu
            .record_host_buffer_release(&requests)
            .map_err(Error::Renderer)?;
        let destinations = pending
            .into_iter()
            .map(|(_, shadow, range)| {
                let writer = shadow.freeze(range, recorded)?;
                Ok(writeback::Destination { shadow, writer })
            })
            .collect::<Result<_, Error>>()?;
        self.recorded_buffer_writebacks.push(writeback::Writeback {
            ticket: writeback::RecordedTicket::Canonical(recorded),
            destinations,
            bytes: 0,
        });
        Ok(())
    }

    pub(in crate::native) fn has_dirty_buffers(&self) -> bool {
        self.pools
            .values()
            .any(|pool| pool.shadow.has_writers().unwrap_or(true))
    }

    /// Distinct canonical wrappers can transition between operations, but
    /// cannot represent shader-side aliasing through two independent buffers
    /// within one operation. Reject that unrepresentable state before recording.
    pub(super) fn buffer_operation_aliases(
        &self,
        inputs: impl IntoIterator<Item = (u64, u64, u64)>,
        written: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        if written.is_empty() {
            return Ok(());
        }
        let inputs: Vec<_> = inputs.into_iter().collect();
        for &(id, offset, size) in written {
            let owner = self.pools.by_id(id).ok_or(Error::Object(id))?;
            let mut writer = owner.shadow.span;
            writer.offset = offset;
            writer.size = size;
            writer.cpu_address = writer.cpu_address.map(|base| base + offset);
            for &(other, offset, size) in &inputs {
                if other == id {
                    continue;
                }
                let Some(other) = self.pools.by_id(other) else {
                    continue;
                };
                let mut reader = other.shadow.span;
                reader.offset = offset;
                reader.size = size;
                reader.cpu_address = reader.cpu_address.map(|base| base + offset);
                if shadow::overlaps(&writer, &reader) {
                    return Err(Error::Unsupported("one GPU operation aliases a writable shadow through distinct canonical pool wrappers".into()));
                }
            }
        }
        Ok(())
    }

    pub(super) fn buffer_alias_dependency(
        &self,
        runtime: &Runtime,
        spans: &[crate::native::virtual_pool::Span],
        same: Option<u64>,
    ) -> Result<(), Error> {
        self.pools.ensure_healthy(runtime)?;
        let dependency = self.pools.pending_epoch(spans, same)?;
        if let Some(epoch) = dependency {
            if runtime.replay_recording {
                static REPORT: std::sync::Once = std::sync::Once::new();
                REPORT.call_once(|| eprintln!("nvn: distinct canonical buffer wrappers require a consumer-prefix materialization bridge"));
                return Err(Error::ReplayDependency(epoch));
            }
            if !runtime.canonical_completion {
                runtime.wait_previous_writers(spans)?;
            }
            // Lifecycle/host consumers run only after all canonical epochs.
            for pool in self.pools.overlapping(spans) {
                if pool.shadow.pending_epoch(spans)?.is_some() {
                    return Err(Error::Unsupported(
                        "unpublished shadow buffer at CPU boundary".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// A replay-side CPU mutation must not change an earlier read-only GPU
    /// operation's still-unpublished inputs. Submit that overlapping prefix
    /// first; unrelated buffers continue without a device or canonical wait.
    pub(super) fn buffer_cpu_write_address(
        &self,
        runtime: &Runtime,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, size)?;
        if runtime.replay_recording {
            self.pools.ensure_healthy(runtime)?;
            for pool in self.pools.overlapping(&spans) {
                if self.gpu.recording_uses_buffer(pool.id) && pool.shadow.input_overlaps(&spans)? {
                    return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
                }
            }
        }
        Ok(())
    }

    pub(super) fn transient(
        &mut self,
        bytes: &[u8],
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        let id = self.id()?;
        let length = bytes.len().max(16) as u64;
        self.gpu
            .create_snapshot_buffer(id, bytes)
            .map_err(Error::Renderer)?;
        transients.push(id);
        Ok((id, 0, length))
    }
}
