//! Original queue positions and their externally observable logical ends.
use super::super::{
    prefix_trace,
    queue::{Published, ReadyRun, Reservation},
};
use super::*;
use crate::graphics::{guest_memory::PoolUse, native_window::PresentJob};

pub(in crate::graphics::guest_commands) enum Work {
    Wait {
        source: Issue,
        end: Issue,
    },
    Present {
        job: Option<Box<PresentJob>>,
        end: Issue,
    },
    Preparing(ReservedWork),
}

impl Work {
    pub fn end(&self) -> &Issue {
        match self {
            Self::Wait { end, .. } | Self::Present { end, .. } => end,
            Self::Preparing(prepared) => &prepared.reservation.end,
        }
    }
}

pub(in crate::graphics::guest_commands) struct ReservedWork {
    reservation: Arc<Reservation>,
    run: ReadyRun,
    active: Option<Cursor>,
}

impl ReservedWork {
    pub fn new(reservation: Arc<Reservation>) -> Self {
        Self {
            reservation,
            run: ReadyRun::default(),
            active: None,
        }
    }

    pub(super) fn drive(
        &mut self,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        ready: &mut Ready,
    ) -> Result<Advance, BootFault> {
        loop {
            if self.run.is_empty() {
                match self.reservation.take_ready(&mut self.run)? {
                    Published::Ready => {
                        if prefix_trace::issue(queue.identity) {
                            prefix_trace::event(format_args!(
                                "edge=ready-run queue_identity={} reservation={} spans={}",
                                queue.identity,
                                self.reservation.end.trace_key(),
                                self.run.span_count(),
                            ));
                        }
                    }
                    Published::Closed => {
                        ready.reservation_end(&self.reservation.end, queue, gpu)?;
                        return Ok(Advance::Complete);
                    }
                    Published::Cancelled => {
                        flush(queue, gpu, ready, "realization-cancelled")?;
                        return Ok(Advance::Blocked(Block::Issue(
                            "preparation-cancelled",
                            self.reservation.end.trace_key() as u64,
                        )));
                    }
                    Published::Failed(error) => {
                        flush(queue, gpu, ready, "realization-failure")?;
                        gpu.resources.report_live_images();
                        return Err(error);
                    }
                    Published::Waiting => {
                        flush(queue, gpu, ready, "prefix-unavailable")?;
                        return Ok(Advance::Blocked(Block::Issue(
                            "reservation",
                            self.reservation.end.trace_key() as u64,
                        )));
                    }
                }
            }
            let span = self.run.front();
            let reservation = self.reservation.end.trace_key();
            let active = self.active.get_or_insert_with(|| {
                if prefix_trace::issue(queue.identity) {
                    prefix_trace::event(format_args!(
                        "edge=fifo queue_identity={} reservation={} fragment={}",
                        queue.identity, reservation, span.ordinal,
                    ));
                }
                Cursor {
                    remaining_syncs: span.sync_count,
                    ..Cursor::default()
                }
            });
            let advance = active.drive(span, reservation, queue, gpu, ready)?;
            if !matches!(advance, Advance::Complete) {
                return Ok(advance);
            }
            let active = self.active.take().unwrap();
            ready.completed(&mut self.run, active.remaining_syncs, queue, gpu)?;
            if gpu.completed_cut(ready) {
                return Ok(Advance::Runnable);
            }
        }
    }

    pub(super) fn cut(&mut self, query: &PoolUse<'_>) -> Result<Option<PoolIssue>, BootFault> {
        // The producer inbox follows the locally acquired run. Only its front
        // can have partially issued programmes or an observation in progress.
        if let Some(issue) = self.reservation.cut(query)? {
            return Ok(Some(issue));
        }
        let cursor = self
            .active
            .as_ref()
            .map_or((0, 0), |c| (c.program, c.point));
        Ok(self.run.cut(query, cursor))
    }
}
