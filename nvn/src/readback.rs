mod fade;
mod pixels;
pub(crate) use fade::FadeRead;
pub use fade::{FadeValues, OperandWords, VertexInputs};
pub(crate) use pixels::PixelRead;
pub use pixels::{ImageSamples, PixelSummary};

use crate::{
    Device, Error, PhysicalSlice, Program, Submission,
    allocation::{Buffer, Span},
    commands::Op,
    context::Context,
};
use ash::vk;
use std::sync::Arc;

pub(crate) fn host_visibility(ctx: &Context, cmd: vk::CommandBuffer, span: &Span) {
    let release = [vk::BufferMemoryBarrier2::default()
        .buffer(span.buffer.handle)
        .offset(span.offset)
        .size(span.len)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ)];
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(&release),
        )
    }
}

pub(crate) fn raw_visibility(ctx: &Context, cmd: vk::CommandBuffer, spans: &[Span]) {
    let release: Vec<_> = spans
        .iter()
        .map(|s| {
            vk::BufferMemoryBarrier2::default()
                .buffer(s.buffer.handle)
                .offset(s.offset)
                .size(s.len)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                .dst_access_mask(vk::AccessFlags2::HOST_READ)
        })
        .collect();
    unsafe {
        ctx.vk.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(&release),
        )
    }
}

impl PhysicalSlice {
    pub fn has_raw_host_mapping(&self) -> bool {
        self.span.buffer.raw_host.is_some()
    }

    /// # Safety
    /// This exact range must have an accepted host visibility release and
    /// completed producer. Hold the GPU admission owner across copy and the
    /// final alias/version check so no later writer can race the mapping.
    pub unsafe fn copy_host_raw(&self, out: &mut [u8]) -> Result<(), Error> {
        let ptr = self
            .span
            .buffer
            .raw_host
            .ok_or(Error::Invalid("raw pool not mapped"))?;
        if out.len() as u64 != self.size() {
            return Err(Error::Invalid("direct raw copy size mismatch"));
        }
        unsafe {
            std::ptr::copy_nonoverlapping(
                (ptr as *const u8).add(self.span.offset as usize),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        Ok(())
    }
}

/// Private staging and its producing submission travel together; no global device borrow to publish.
pub struct Readback {
    pub(crate) stage: Arc<Buffer>,
    pub(crate) ticket: Submission,
}

/// Immutable coherent staging, owned independently of the device lock. No
/// guest mapping or GPU writer can acquire this private allocation again.
pub struct PublishedReadback {
    stage: Arc<Buffer>,
    data: std::ptr::NonNull<u8>,
}

impl PublishedReadback {
    pub fn bytes(&self) -> &[u8] {
        // The exact readback completed, including its host-read barrier, and
        // the mapping and allocation both outlive the returned slice.
        unsafe { std::slice::from_raw_parts(self.data.as_ptr(), self.stage.size as usize) }
    }
}

impl Drop for PublishedReadback {
    fn drop(&mut self) {
        unsafe { self.stage.ctx.vk.unmap_memory(self.stage.memory.raw) };
    }
}
impl Readback {
    pub fn receipt(&self) -> &Submission {
        &self.ticket
    }
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        Ok(self.publish()?.bytes().to_vec())
    }
    pub fn publish(self) -> Result<PublishedReadback, Error> {
        if !self.ticket.wait_timeout(u64::MAX)? {
            return Err(ash::vk::Result::TIMEOUT.into());
        }
        Ok(PublishedReadback {
            data: self.stage.map_readback()?,
            stage: self.stage,
        })
    }
}

impl Device {
    /// Append the host-visible copies to the actual producer batch. Each
    /// observer gets private storage and the same fault-checked receipt. Pack
    /// each observer's exact fragments in order without reading their gaps.
    pub fn submit_observed(
        &mut self,
        programs: &[Program],
        sources: &[&[PhysicalSlice]],
        host_raw: &[PhysicalSlice],
    ) -> Result<(Submission, Vec<Readback>), Error> {
        if sources.is_empty() && host_raw.is_empty() {
            return Ok((self.submit(programs)?, Vec::new()));
        }
        let mut stages = Vec::with_capacity(sources.len());
        let suffix = self.compile(|r| {
            if !host_raw.is_empty() {
                if host_raw.iter().any(|s| {
                    !s.has_raw_host_mapping() || !Arc::ptr_eq(&s.span.buffer.ctx, self.context())
                }) {
                    return Err(Error::Invalid("invalid raw host release"));
                }
                r.ops.push(Op::HostRaw(
                    host_raw.iter().map(|s| s.span.clone()).collect(),
                ));
            }
            for group in sources {
                let size = group.iter().try_fold(0u64, |size, source| {
                    if !(source.address() | source.size()).is_multiple_of(4) {
                        return Err(Error::Invalid("unaligned observed readback"));
                    }
                    size.checked_add(source.size())
                        .ok_or(Error::Invalid("observed readback size overflow"))
                })?;
                let stage = Buffer::readback(self.context(), size)?;
                let dst = Span {
                    buffer: stage.clone(),
                    offset: 0,
                    len: size,
                };
                let mut offset = 0;
                for source in *group {
                    r.attach(source, true, false, false)?;
                    r.ops.push(Op::Copy {
                        src: source.span.clone(),
                        dst: dst.slice(offset, source.size()),
                    });
                    offset += source.size();
                }
                r.ops.push(Op::HostRead(dst));
                stages.push(stage);
            }
            Ok(())
        })?;
        let mut batch = Vec::with_capacity(programs.len() + 1);
        batch.extend_from_slice(programs);
        batch.push(suffix);
        let ticket = self.submit(&batch)?;
        let reads = stages
            .into_iter()
            .map(|stage| Readback {
                stage,
                ticket: ticket.clone(),
            })
            .collect();
        Ok((ticket, reads))
    }
}
