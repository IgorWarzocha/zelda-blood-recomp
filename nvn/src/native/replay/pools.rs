//! Private native GPU storage per physical backing; CPU arenas are not GPU lifetime.
use super::{Error, Executor, Range};
use crate::native::DeviceSession;
use std::sync::Arc;
mod inputs;
mod ownership;
pub(in crate::native) use ownership::BufferOwner;
mod registry;
pub(super) use registry::Registry;
mod shadow;
mod storage;
mod visibility;
mod writeback;
mod writes;
pub(super) use shadow::InputScope;
pub(super) use shadow::OrderedTextureRead;
pub(super) use shadow::Shadow;
pub(in crate::native) use shadow::{GpuGeneration, GpuGenerationFacts};
pub(super) use shadow::{InputCopy, InputCopyReuse};
pub(in crate::native) use writeback::{BufferWriteback, RecordedBufferWriteback};

pub(super) use storage::Pool;

impl Executor {
    fn record_buffer_snapshot(
        &mut self,
        runtime: &DeviceSession,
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
                let writer = shadow.freeze(runtime, range, recorded)?;
                Ok(writeback::Destination { shadow, writer })
            })
            .collect::<Result<_, Error>>()?;
        self.open.publications.buffer(writeback::Writeback {
            ticket,
            destinations,
            bytes,
        })?;
        Ok(())
    }

    pub(in crate::native) fn has_dirty_buffers(&self) -> bool {
        self.memory
            .pools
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
            let owner = self.memory.pools.by_id(id).ok_or(Error::Object(id))?;
            let mut writer = owner.shadow.span;
            writer.offset = offset;
            writer.size = size;
            writer.cpu_address = writer.cpu_address.map(|base| base + offset);
            for &(other, offset, size) in &inputs {
                if other == id {
                    continue;
                }
                let Some(other) = self.memory.pools.by_id(other) else {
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
        runtime: &DeviceSession,
        spans: &[crate::native::virtual_pool::Span],
        same: Option<u64>,
    ) -> Result<(), Error> {
        self.memory.pools.ensure_healthy(runtime)?;
        let dependency = self.memory.pools.pending_epoch(spans, same)?;
        if let Some(epoch) = dependency {
            if runtime.phase.recording() {
                static REPORT: std::sync::Once = std::sync::Once::new();
                REPORT.call_once(|| eprintln!("nvn: distinct canonical buffer wrappers require a consumer-prefix materialization bridge"));
                return Err(Error::blocked_on_replay(epoch));
            }
            if !runtime.phase.canonical() {
                runtime.wait_previous_writers(spans)?;
            }
            // Lifecycle/host consumers run only after all canonical epochs.
            for pool in self.memory.pools.overlapping(spans) {
                if pool.shadow.owns_any(spans)? {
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
        runtime: &DeviceSession,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, size)?;
        if runtime.phase.recording() {
            self.memory.pools.ensure_healthy(runtime)?;
            for pool in self.memory.pools.overlapping(&spans) {
                if self.gpu.recording_uses_buffer(pool.id) && pool.shadow.input_overlaps(&spans)? {
                    return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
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
