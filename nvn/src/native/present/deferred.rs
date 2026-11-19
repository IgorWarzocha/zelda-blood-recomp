//! Immutable present copies let recording continue while verdicts are checked.
use super::*;
use crate::native::DeviceSession;

#[derive(Clone, Copy)]
pub(in crate::native) struct Retained {
    pub source: crate::native::frame_dump::Source,
    pub faults: Option<crate::native::ReplayEpoch>,
    pub replay_ns: u64,
    pub timing_valid: bool,
}

impl DeviceSession {
    pub(super) fn prepare_queued_present(
        &mut self,
        queue: u64,
        present: &mut Presentation,
    ) -> Result<Option<super::super::ReplayProgress>, Error> {
        let _trace = platform::frame_trace::Span::begin(
            "present_source",
            format_args!(
                "queue={queue} window={} source={} retained={}",
                present.window,
                present.texture.serial.value(),
                present.retained.is_some()
            ),
        );
        if let Some(retained) = present.retained {
            // Physical completion alone is insufficient. The scheduler admits
            // this source only after every captured shader verdict validates.
            if !self.fault_checks_done_through(retained.faults)? {
                return Err(Error::Argument);
            }
            return Ok(None);
        }
        // Diagnostic provenance captures the original producer and resources
        // together. Retain that exact source boundary while capture is armed.
        if self.frame_dump.is_some() {
            if let Some(epoch) = self.pending_fault_epoch()? {
                return Ok(Some(super::super::ReplayProgress::Blocked(
                    epoch,
                    "present-fault-verdict",
                )));
            }
        }
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let prepared = renderer.prepare_present_source(self, queue, present.texture);
        self.renderer = Some(renderer);
        if let Some(progress) = prepared? {
            return Ok(Some(progress));
        }
        if self.frame_dump.is_some() {
            self.renderer
                .as_mut()
                .ok_or(Error::Argument)?
                .scene_present_source(queue)?;
            return Ok(None);
        }
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let source = renderer
            .capture_present_source(self, present.texture, present.crop, present.extent)
            .and_then(|source| {
                renderer.scene_present_source(queue)?;
                Ok(source)
            });
        self.renderer = Some(renderer);
        let (source, timing_valid) = source?;
        present.retained = Some(Retained {
            source,
            faults: self.pending_fault_epoch()?,
            replay_ns: std::mem::take(&mut self.replay_ns),
            timing_valid,
        });
        static CAPTURED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = CAPTURED.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: immutable present sources recorded={count}; copy seals before queue continuation, fault validation and guest present ticket remain pending"
            );
        }
        // The normal loan submits the copy before detaching this job. No
        // present outcome, guest frame count or completed ticket exists yet.
        Ok(Some(super::super::ReplayProgress::Yielded(
            "present-source-captured",
        )))
    }
}
