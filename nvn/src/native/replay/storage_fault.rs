//! Optional reflected roots are tested by the GPU, not declared executed by
//! preflight. A command with unavailable alternatives checks its real miss latch
//! before any outputs or completion callbacks can be published.
mod association;
mod capture;
mod ledger;
mod native;
mod recording;
mod scalars;
mod scene;
mod validation;
mod validation_batch;
pub(super) use ledger::GraphicsLaunch;
pub(in crate::native) use ledger::{Pending, PendingSources};
pub(in crate::native) use native::BindingCapture;
pub(super) use native::{
    BoundCache as NativeBoundCache, BoundGeometry as NativeBoundGeometry,
    Mappings as NativeMappings, NativeContext, Recording as NativeRecording,
};
pub(super) use scalars::capture_source_from_env;

use super::{Error, Executor, Runtime};
use shader::{CacheKey, Stage};
use std::sync::Arc;

const FAULT_BYTES: u64 = 32;

#[derive(Clone)]
pub(super) struct Check {
    buffer: u64,
    offset: u64,
    stage: Stage,
    key: CacheKey,
    native_scalar_capture: bool,
    native_context: Option<Arc<NativeContext>>,
    capture: Option<Arc<capture::Inputs>>,
    graphics_launch: Option<Arc<GraphicsLaunch>>,
    pending: Option<Arc<Pending>>,
}

pub(in crate::native) struct Readback<T> {
    ticket: T,
    checks: Vec<Check>,
    evidence_required: bool,
    scene_receipt: Option<vk::SealedBatch>,
}
pub(in crate::native) type Recorded = Readback<vk::RecordedBufferReadback>;
pub(in crate::native) type Submitted = Readback<vk::BufferReadbackTicket>;

impl Recorded {
    pub(super) fn needs_parent_receipt(&self) -> bool {
        self.scene_receipt.is_none()
    }

    pub(super) fn retained_bytes(&self) -> u64 {
        u64::from(self.scene_receipt.is_some()) * 4
            + self
                .checks
                .iter()
                .map(|check| {
                    check.fault_bytes()
                        + check
                            .capture
                            .as_ref()
                            .map_or(0, |inputs| inputs.bytes() * 2)
                })
                .sum::<u64>()
    }
    pub(super) fn bind(self, batch: Option<vk::SubmittedBatch>) -> Result<Submitted, Error> {
        let batch = match &self.scene_receipt {
            Some(receipt) => receipt.submitted().map_err(Error::Renderer)?,
            None => batch.ok_or(Error::Argument)?,
        };
        let ticket = batch
            .bind_buffer_readback(self.ticket)
            .map_err(Error::Renderer)?;
        for pending in self
            .checks
            .iter()
            .filter_map(|check| check.pending.as_ref())
        {
            pending.bind(batch)?;
        }
        Ok(Readback {
            ticket,
            checks: self.checks,
            evidence_required: self.evidence_required,
            scene_receipt: self.scene_receipt,
        })
    }
}

impl Submitted {
    pub(in crate::native) fn pending_native_contexts(batches: &[Self], error: Error) -> Error {
        let count = batches
            .iter()
            .map(|batch| batch.checks.len())
            .sum::<usize>();
        let contexts: Vec<_> = batches
            .iter()
            .rev()
            .flat_map(|batch| batch.checks.iter().rev())
            .take(2)
            .map(|check| (check.stage, check.key, &check.native_context))
            .collect();
        error.context(format!("hardware proof failed; latest immutable pending verdicts (not established faulting commands)={contexts:#x?}; omitted_checks={}; no GPU verdict bytes inspected or canonical results published", count.saturating_sub(2)))
    }

    pub(in crate::native) fn count(&self) -> u64 {
        self.checks.len() as u64 + u64::from(self.scene_receipt.is_some())
    }
    pub(in crate::native) fn submitted(&self) -> vk::Submitted {
        self.ticket.submitted()
    }
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.ticket.retained_bytes()
            + self
                .checks
                .iter()
                .filter_map(|check| check.capture.as_ref())
                .map(|inputs| inputs.bytes())
                .sum::<u64>()
    }
    pub(in crate::native) fn validate(&self, completed: &vk::Completed) -> Result<(), Error> {
        let result = self
            .ticket
            .with_ranges(completed, |ranges| self.validate_ranges(ranges))
            .map_err(Error::Renderer)
            .and_then(|result| result);
        association::validate(&self.ticket, completed, self.evidence_required, result)?;
        self.finish_validation();
        Ok(())
    }

    fn validate_ranges(&self, ranges: &[&[u8]]) -> Result<(), Error> {
        if self.scene_receipt.is_some() {
            return scene::validate(ranges);
        }
        if ranges.len() != self.checks.iter().map(Check::range_count).sum::<usize>() {
            return Err(Error::Argument);
        }
        let mut offset = 0;
        for check in &self.checks {
            let end = offset + check.range_count();
            check.validate_ranges(&ranges[offset..end])?;
            offset = end;
        }
        Ok(())
    }

    fn finish_validation(&self) {
        for pending in self
            .checks
            .iter()
            .filter_map(|check| check.pending.as_ref())
        {
            pending.complete();
        }
    }
}

pub(super) fn native_check(
    buffer: u64,
    offset: u64,
    stage: Stage,
    identity: [u8; 32],
    context: NativeContext,
    capture_scalars: bool,
) -> Check {
    Check {
        buffer,
        offset,
        stage,
        key: identity.into(),
        native_scalar_capture: capture_scalars,
        native_context: Some(Arc::new(context)),
        capture: None,
        graphics_launch: None,
        pending: None,
    }
}
