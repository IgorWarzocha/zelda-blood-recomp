//! Retain one resource-independent visibility command on the RADV device.
use super::Device;
use crate::{Error, PhysicalSlice, Program, Submission, allocation::Span, commands::Op};
use std::sync::Arc;

impl Device {
    /// Make an actual CPU consumer's raw sources host-visible. The caller
    /// owns exact alias authority and records the receipt only for its spans.
    pub fn release_host_raw_after(
        &mut self,
        prefix: &[Program],
        sources: &[PhysicalSlice],
    ) -> Result<(Submission, bool), Error> {
        if sources.is_empty() {
            return Err(Error::Invalid("empty host release"));
        }
        if sources
            .iter()
            .any(|s| !s.has_raw_host_mapping() || !Arc::ptr_eq(&s.span.buffer.ctx, self.context()))
        {
            return Err(Error::Invalid("invalid raw host release"));
        }
        // The memory barrier released all preceding graphics writes, not just
        // the requesting observer's spans. Lend it only at the same accepted
        // tail, without overtaking queued uploads, waits or an alias bridge.
        if prefix.is_empty()
            && let Ok(cut) = self.raw_host_release_cut()
            && cut.value() == self.submitted
        {
            self.timeline.check_alive()?;
            self.faults.status()?;
            return Ok((cut.clone(), true));
        }
        let (release, recorded) = self.raw_host_release(sources.iter().map(|s| &s.span))?;
        let mut batch = Vec::with_capacity(prefix.len() + 1);
        batch.extend_from_slice(prefix);
        batch.push(release);
        let receipt = self.submit(&batch)?;
        self.host_raw_cut = Some(receipt.clone());
        trace(receipt.value(), sources.len(), recorded);
        Ok((receipt, false))
    }

    /// A previously accepted broad barrier can cover an older original writer
    /// even after unrelated submits. The caller must qualify the exact still-Raw
    /// fragments and their latest guarded writers; this grants no byte authority.
    pub fn lend_observed_host_raw(
        &self,
        newest: &Submission,
        sources: &[PhysicalSlice],
    ) -> Option<Submission> {
        let cut = self.observed_host_raw_cut(newest).ok()?;
        if sources.is_empty()
            || sources.iter().any(|s| {
                !s.has_raw_host_mapping() || !Arc::ptr_eq(&s.span.buffer.ctx, self.context())
            })
        {
            return None;
        }
        Some(cut.clone())
    }

    fn raw_host_release_cut(&self) -> Result<&Submission, &'static str> {
        let cut = self.host_raw_cut.as_ref().ok_or("no_release")?;
        if !self.mapped_uploads.is_empty() {
            Err("mapped_uploads")
        } else if !self.new_images.is_empty() {
            Err("new_images")
        } else if self.deferred_graphics_wait.is_some() {
            Err("graphics_wait")
        } else if self.postprocess_lineage.is_some() {
            Err("postprocess_lineage")
        } else {
            Ok(cut)
        }
    }

    /// Check the existing broad release for an original writer. This is not
    /// permission to access any storage; the alias and mapping owner must
    /// independently qualify every exact fragment.
    pub fn observed_host_raw_cut(&self, writer: &Submission) -> Result<&Submission, &'static str> {
        let cut = self.raw_host_release_cut()?;
        if !cut.same_timeline(writer) {
            Err("different_timeline")
        } else if cut.value() < writer.value() {
            Err("older_than_writer")
        } else {
            Ok(cut)
        }
    }

    pub(crate) fn raw_host_release<'a>(
        &mut self,
        spans: impl Iterator<Item = &'a Span>,
    ) -> Result<(Program, bool), Error> {
        let lineage = self.postprocess_lineage.is_some();
        if !lineage && let Some(program) = &self.host_raw_program {
            return Ok((program.clone(), false));
        }
        let ranges = if lineage {
            spans.cloned().collect()
        } else {
            Box::default()
        };
        let program = self.compile(|r| {
            r.ops.push(Op::HostRaw(ranges));
            Ok(())
        })?;
        if !lineage {
            self.host_raw_program = Some(program.clone());
        }
        Ok((program, true))
    }
}

pub(crate) fn trace(batch: u64, ranges: usize, recorded: bool) {
    platform::frame_trace::event(
        "nvn_raw_host_visibility",
        format_args!("batch={batch} ranges={ranges} barriers=1 recorded={recorded}"),
    );
}
