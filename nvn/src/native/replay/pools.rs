//! One independently allocated coherent GPU buffer per physical backing.
use super::{Error, Executor, Range, Runtime};
use std::sync::Arc;
mod canonical;
mod shadow;
mod writeback;
use shadow::Shadow;
pub(in crate::native) use writeback::{BufferWriteback, RecordedBufferWriteback};

pub(super) struct Pool {
    pub(super) id: u64,
    pub(super) shadow: Arc<Shadow>,
}
impl Pool {
    pub(super) fn storage_offset(&self, offset: u64) -> Result<u64, Error> {
        if offset > self.shadow.span.size {
            return Err(Error::Argument);
        }
        Ok(offset)
    }
}

impl Executor {
    pub(super) fn range(
        &mut self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<(u64, u64, u64), Error> {
        if range.address == 0 {
            return Err(Error::Unsupported("unbound buffer descriptor".into()));
        }
        let span = if range.size == 0 {
            runtime.gpu_contiguous(range.address)?
        } else {
            let spans = runtime.gpu_spans(range.address, range.size)?;
            let [span] = spans.as_slice() else {
                return Err(Error::Unsupported("buffer descriptor crosses noncontiguous physical mappings; sparse buffers required".into()));
            };
            *span
        };
        runtime.counter_span_dependency(&[span])?;
        self.materialize_texture_span(runtime, span.serial, span.offset, span.size)?;
        // The same shadow consumes prior GPU results in queue order. Distinct
        // canonical aliases must publish their producer before capturing RAM.
        self.buffer_alias_dependency(runtime, &[span], Some(span.serial))?;
        if !self.pools.contains_key(&span.serial) {
            let mut id = self.id()?;
            let canonical = canonical::import(runtime, &mut self.gpu, id, span)?;
            let canonical_host = if canonical && canonical::vram_experiment() {
                let host = id;
                id = self.id()?;
                Some(host)
            } else {
                None
            };
            let source = Shadow::new(runtime, span, canonical, canonical_host)?;
            if !canonical || canonical_host.is_some() {
                self.gpu
                    .create_buffer(id, span.storage_size)
                    .map_err(Error::Renderer)?;
            }
            self.gpu
                .set_buffer_publication(id, source.clone())
                .map_err(Error::Renderer)?;
            self.pools.insert(span.serial, Pool { id, shadow: source });
        }
        let pool = &self.pools[&span.serial];
        // Alias/materialization dependencies above have made canonical bytes
        // current. A different wrapper/image can mutate them without a CPU
        // store, so native CPU stamps alone cannot prove mirror residency.
        pool.shadow.observe_mirror_version(runtime)?;
        Ok((pool.id, span.offset, span.size))
    }

    /// Keep GPU output resident. A real CPU/guest-release boundary freezes one
    /// immutable snapshot of the coalesced final version, not one per operation.
    pub(super) fn record_buffer_writes(
        &mut self,
        runtime: &Runtime,
        ranges: &[(u64, u64, u64)],
    ) -> Result<(), Error> {
        for &(id, _, size) in ranges {
            if size != 0 && !self.pools.values().any(|pool| pool.id == id) {
                return Err(Error::Object(id));
            }
        }
        if ranges.is_empty() {
            return Ok(());
        }
        let recorded = self.gpu.recorded().ok_or(Error::Argument)?;
        let epoch = runtime.active_replay_epoch()?;
        for pool in self.pools.values() {
            let mut spans: Vec<_> = ranges
                .iter()
                .filter(|r| r.0 == pool.id && r.2 != 0)
                .map(|r| {
                    let end =
                        r.1.checked_add(r.2)
                            .filter(|end| *end <= pool.shadow.span.size)
                            .ok_or(Error::Argument)?;
                    Ok(usize::try_from(r.1).map_err(|_| Error::Argument)?
                        ..usize::try_from(end).map_err(|_| Error::Argument)?)
                })
                .collect::<Result<_, Error>>()?;
            shadow::union(&mut spans);
            let invalidated: Vec<_> = spans
                .iter()
                .map(|range| (range.start as u64, range.len() as u64))
                .collect();
            runtime.invalidate_gpu_uniform_ranges(pool.shadow.span.serial, &invalidated)?;
            for range in spans {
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
            let ranges = if !include_device_only && pool.shadow.span.cpu_address.is_none() {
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
        // Queue-ordered DMA publishes exact dirty bytes without CPU snapshots
        // or merging. Both buffers stay owned through actual GPU completion.
        for (id, shadow, range) in &pending {
            if let Some(host) = shadow.canonical_host {
                self.gpu
                    .copy_buffer(
                        *id,
                        range.start as u64,
                        host,
                        range.start as u64,
                        range.len() as u64,
                    )
                    .map_err(Error::Renderer)?;
            }
        }
        let requests: Vec<_> = pending
            .iter()
            .map(|(id, shadow, range)| vk::BufferReadback {
                buffer: shadow.canonical_host.unwrap_or(*id),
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

    pub(super) fn mask_gpu_uniform_capture(
        &self,
        spans: &[crate::native::virtual_pool::Span],
        valid: &mut [bool],
    ) -> Result<(), Error> {
        for pool in self.pools.values() {
            pool.shadow.mask_owned_capture(spans, valid)?;
        }
        Ok(())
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
            let owner = self
                .pools
                .values()
                .find(|pool| pool.id == id)
                .ok_or(Error::Object(id))?;
            let mut writer = owner.shadow.span;
            writer.offset = offset;
            writer.size = size;
            writer.cpu_address = writer.cpu_address.map(|base| base + offset);
            for &(other, offset, size) in &inputs {
                if other == id {
                    continue;
                }
                let Some(other) = self.pools.values().find(|pool| pool.id == other) else {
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
        let mut dependency = None;
        for (&serial, pool) in &self.pools {
            if same == Some(serial) {
                continue;
            }
            if let Some(epoch) = pool.shadow.pending_epoch(spans)? {
                if dependency.is_none_or(|old: crate::native::ReplayEpoch| old.0 < epoch.0) {
                    dependency = Some(epoch);
                }
            }
        }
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
            for pool in self.pools.values() {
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
            for pool in self.pools.values() {
                if self.gpu.recording_uses_buffer(pool.id) && pool.shadow.input_overlaps(&spans)? {
                    return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
                }
            }
        }
        Ok(())
    }

    pub(in super::super) fn retire_pools(&mut self, runtime: &Runtime) -> Result<(), Error> {
        let live = runtime.live_pool_serials()?;
        let retired: Vec<_> = self
            .pools
            .keys()
            .copied()
            .filter(|serial| !live.contains(serial))
            .collect();
        for serial in retired {
            let pool = self.pools.get(&serial).ok_or(Error::Object(serial))?;
            if pool.shadow.has_writers()? {
                return Err(Error::Unsupported(
                    "shadow pool retired before canonical completion".into(),
                ));
            }
            if pool.shadow.canonical_host.is_some() && self.gpu.recording_uses_buffer(pool.id) {
                // Its pre-body publication still resolves the imported source
                // ID. Retire the pair on the next boundary after submission.
                continue;
            }
            self.gpu.destroy_buffer(pool.id).map_err(Error::Renderer)?;
            if let Some(host) = pool.shadow.canonical_host {
                self.gpu.destroy_buffer(host).map_err(Error::Renderer)?;
            }
            self.pools.remove(&serial);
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
            .create_buffer(id, length)
            .map_err(Error::Renderer)?;
        transients.push(id);
        self.gpu.upload(id, 0, bytes).map_err(Error::Renderer)?;
        Ok((id, 0, length))
    }
}
