//! Queue ownership ends at the real texture-copy receipt, not a display count.
use super::*;
use crate::graphics::native_window::PresentJob;

impl Gpu<'_> {
    pub(super) fn issue_present(
        &mut self,
        queue: &mut Queue,
        job: &mut Option<Box<PresentJob>>,
        end: &Issue,
    ) -> Result<Advance, BootFault> {
        // The predecessor prefix was flushed by the caller. A cancelled
        // present stays an unresolved queue position until process teardown.
        // Its slot, sync and later work cannot observe an invented copy.
        let Some(job) = job.take() else {
            return Ok(present_closed(end));
        };
        let Some(copy) = job.issue(
            self.device,
            self.renderer,
            self.scene,
            self.resources,
            self.window,
        )?
        else {
            platform::frame_trace::event(
                "nvn_queued_present",
                format_args!(
                    "edge=cancelled-close queue_identity={} issue={}",
                    queue.identity,
                    end.trace_key()
                ),
            );
            return Ok(present_closed(end));
        };
        let predecessor = queue.tail.as_ref().map(nvn::Submission::value);
        platform::frame_trace::event(
            "nvn_queued_present",
            format_args!(
                "edge=accepted queue_identity={} issue={} predecessor={predecessor:?} copy={}",
                queue.identity,
                end.trace_key(),
                copy.value()
            ),
        );
        self.accepted_submission = true;
        self.publish(end, Some(copy.clone()))?;
        queue.tail = Some(copy);
        self.resources.report_sampled_history();
        Ok(Advance::Complete)
    }
}

fn present_closed(end: &Issue) -> Advance {
    Advance::Blocked(Block::Issue("present-closed", end.trace_key() as u64))
}
