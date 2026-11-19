//! Bridge workspace admission is physical, not a canonical image consumer.
use super::*;
use crate::record::Body;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const BUDGET: u64 = 64 * 1024 * 1024;
mod tiled_source;
pub(in crate::native::replay::textures) use tiled_source::TiledSource;
mod workspace;

struct Lease {
    recorded: vk::Recorded,
    submitted: Option<vk::Submitted>,
    bytes: u64,
    retired: Arc<AtomicBool>,
}

pub(in crate::native::replay) struct Retirement(Arc<AtomicBool>);
impl Drop for Retirement {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(in crate::native::replay) struct Scratch {
    workspace: workspace::Workspace,
    tiled_source: tiled_source::Slot,
    leases: Vec<Lease>,
    waiting: std::collections::HashMap<u64, vk::Recorded>,
}

impl Scratch {
    pub(in crate::native::replay) fn bytes(&self) -> u64 {
        self.workspace
            .bytes()
            .saturating_add(self.tiled_source.bytes())
            .saturating_add(self.pending_bytes())
    }

    pub(in crate::native::replay) fn pending_bytes(&self) -> u64 {
        self.leases
            .iter()
            .filter(|l| !l.retired.load(Ordering::Acquire))
            .fold(0u64, |n, l| n.saturating_add(l.bytes))
    }

    pub(super) fn retain(&mut self, recorded: vk::Recorded, bytes: u64) -> Retirement {
        self.leases.retain(|l| !l.retired.load(Ordering::Acquire));
        let retired = Arc::new(AtomicBool::new(false));
        self.leases.push(Lease {
            recorded,
            bytes,
            submitted: None,
            retired: retired.clone(),
        });
        Retirement(retired)
    }

    pub(in crate::native::replay) fn bind(
        &mut self,
        batch: vk::SubmittedBatch,
    ) -> Result<(), Error> {
        for lease in &mut self.leases {
            if lease.submitted.is_none()
                && !lease.retired.load(Ordering::Acquire)
                && batch.command_buffers().0 == lease.recorded.command_buffer()
            {
                if !batch.covers(lease.recorded) {
                    return Err(Error::Argument);
                }
                lease.submitted = Some(batch.submitted());
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn ready(
        &self,
        queue: u64,
        waiter: vk::CompletionWaiter,
    ) -> Result<bool, Error> {
        let Some(recorded) = self.waiting.get(&queue) else {
            return Ok(true);
        };
        let Some(lease) = self.leases.iter().find(|l| l.recorded == *recorded) else {
            return Ok(true);
        };
        if lease.retired.load(Ordering::Acquire) {
            return Ok(true);
        }
        let submitted = lease.submitted.ok_or(Error::Argument)?;
        Ok(waiter
            .poll()
            .map_err(Error::Renderer)?
            .is_some_and(|done| done.covers(submitted)))
    }
}

impl Executor {
    /// Admit before any consuming command/present side effects. One whole
    /// command may exceed the budget; splitting its queued-input prologue or
    /// retrying a partly issued command is not a valid workspace limit.
    pub(in crate::native::replay) fn admit_bridge_scratch(
        &mut self,
        queue: u64,
    ) -> Result<bool, Error> {
        if self.bridge_scratch.bytes() >= BUDGET || self.bridge_scratch.waiting.contains_key(&queue)
        {
            self.gpu.poll_completed().map_err(Error::Renderer)?;
            self.bridge_scratch
                .leases
                .retain(|l| !l.retired.load(Ordering::Acquire));
        }
        self.bridge_scratch.waiting.remove(&queue);
        let mut remaining = self.bridge_scratch.bytes();
        if remaining < BUDGET {
            return Ok(true);
        }
        for lease in &self.bridge_scratch.leases {
            remaining = remaining.saturating_sub(lease.bytes);
            if remaining < BUDGET {
                self.bridge_scratch.waiting.insert(queue, lease.recorded);
                // The ordinary Yielded prefix binds this exact recording to
                // Submitted. Readiness waits on hardware, never CPU visibility.
                static WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let n = WAITS.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: image-to-buffer scratch physical suspensions={n} queue={queue:#x} bytes={}; preserving GPU bridge, no canonical pressure fallback",
                        self.bridge_scratch.bytes()
                    );
                }
                return Ok(false);
            }
        }
        Err(Error::Argument)
    }

    pub(in crate::native::replay) fn bridge_scratch_consumer(command: &Body) -> bool {
        matches!(
            command,
            Body::Draw(_)
                | Body::DrawIdx(_)
                | Body::DrawIdxInd(_)
                | Body::DrawMesh(_)
                | Body::DrawMeshInd(_)
                | Body::Dispatch(_)
                | Body::DispatchInd(_)
                | Body::CopyB2B(_)
                | Body::CopyB2T(_)
                | Body::CopyT2B(_)
                | Body::CopyT2T(_)
                | Body::ClearBuf(_)
                | Body::ClearTex(_)
                | Body::UpdateUb(_)
                | Body::ClearColor(_)
                | Body::ClearDs(_)
                | Body::ReportCounter(_)
                | Body::ResetCounter(_)
        )
    }
}
