use crate::{
    Device, Error, PhysicalSlice, Program, Submission,
    allocation::{Buffer, Span},
    commands::Op,
};
use std::sync::Arc;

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
    /// observer gets private storage and the same fault-checked receipt.
    pub fn submit_observed(
        &mut self,
        programs: &[Program],
        sources: &[PhysicalSlice],
    ) -> Result<(Submission, Vec<Readback>), Error> {
        if sources.is_empty() {
            return Ok((self.submit(programs)?, Vec::new()));
        }
        let mut stages = Vec::with_capacity(sources.len());
        let suffix = self.compile(|r| {
            for source in sources {
                r.attach(source, true, false, false)?;
                let stage = Buffer::readback(self.context(), source.size())?;
                let dst = Span {
                    buffer: stage.clone(),
                    offset: 0,
                    len: source.size(),
                };
                r.ops.push(Op::Copy {
                    src: source.span.clone(),
                    dst: dst.clone(),
                });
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
