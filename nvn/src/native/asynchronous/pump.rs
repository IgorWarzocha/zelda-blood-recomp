//! One worker scans independent queue heads; a suspended head never owns it.
use super::*;
impl Runtime {
    pub(super) fn observe_gpu_wait_admission(&self, job: &Job) {
        let Kind::Commands { waits, .. } = &job.kind else {
            return;
        };
        let pending = waits
            .iter()
            .filter(|&&ticket| !self.ticket_done(ticket))
            .count();
        if pending == 0 {
            return;
        }
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static ADMITTED: AtomicU64 = AtomicU64::new(0);
        let count = ADMITTED.fetch_add(1, Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: ordered GPU sync consumers admitted={count} ticket={} submitted_dependencies={pending}; full producer native submissions precede consumer, physical/fault/canonical guest completion unchanged",
                job.ticket,
            );
        }
    }

    pub(super) fn job_ready(&self, job: &Job) -> Result<bool, Error> {
        if let Some(epoch) = job.blocked {
            if !self.canonical_epoch_done(epoch)? {
                return Ok(false);
            }
        }
        Ok(match &job.kind {
            // One native Vulkan queue orders all bodies. A fully sealed
            // producer need not finish on the CPU before recording its GPU
            // consumer; CPU operands/events/tickets keep canonical completion.
            Kind::Commands { waits, .. } => waits.iter().all(|&t| self.gpu_dependency_submitted(t)),
            Kind::Present(present) => {
                let serial = present.texture.serial.value();
                let texture = self.textures.get(&serial).ok_or(Error::Object(serial))?;
                let size = super::super::texture_layout::layout(&texture.desc)
                    .map_err(|error| {
                        Error::Unsupported(format!("present dependency layout: {error:?}"))
                    })?
                    .size;
                self.pending_counter_epoch(&self.gpu_spans(texture.storage, size)?)?
                    .is_none()
            }
        })
    }
    pub(super) fn any_ready(&self) -> Result<bool, Error> {
        if self.replay_in_flight() {
            return Ok(true);
        }
        for (&queue, jobs) in &self.asynchronous.queues {
            if let Some(job) = jobs.front() {
                if self.job_ready(job)?
                    && self
                        .renderer
                        .as_ref()
                        .ok_or_else(|| Error::Unsupported("GPU replay is not initialized".into()))?
                        .submission_ready(self, queue)?
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
