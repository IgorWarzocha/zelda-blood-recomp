//! Original queue positions and their externally observable logical ends.
use super::super::{
    prefix_trace,
    queue::{Published, Reservation},
};
use super::*;
use crate::graphics::{guest_memory::PoolUse, native_window::PresentJob};
use std::sync::{Arc, OnceLock};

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
    active: Option<Prefix>,
    supplied_drained_head: bool,
}

impl ReservedWork {
    pub fn new(reservation: Arc<Reservation>) -> Self {
        Self {
            reservation,
            active: None,
            supplied_drained_head: false,
        }
    }

    pub(super) fn drive(
        &mut self,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        ready: &mut Ready,
    ) -> Result<Advance, BootFault> {
        static DRAIN_PREFIX: OnceLock<bool> = OnceLock::new();
        let supply_drained = *DRAIN_PREFIX.get_or_init(|| {
            std::env::var("ZELDA_NVN_DRAINED_GRAPHICS_PREFIX").as_deref() == Ok("1")
        });
        let mut prior_fragment = None;
        loop {
            if self.active.is_none() {
                let prefix = match self.reservation.next()? {
                    Published::Prefix(prefix) => prefix,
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
                };
                if prefix_trace::issue(queue.identity) {
                    prefix_trace::event(format_args!(
                        "edge=fifo queue_identity={} reservation={} fragment={}",
                        queue.identity, prefix.reservation, prefix.ordinal,
                    ));
                }
                if supply_drained
                    && !self.supplied_drained_head
                    && let Some(after) = prior_fragment
                    && let Some(drained) = ready.drained_supply(gpu)
                {
                    // Only one additional cut per reservation. The next
                    // fragment is owned but wholly untouched by this cut.
                    let programs = ready.programs.len();
                    flush(queue, gpu, ready, "graphics-drained-prefix")?;
                    self.supplied_drained_head = true;
                    let batch = queue
                        .tail
                        .as_ref()
                        .expect("nonempty native submission")
                        .value();
                    platform::frame_trace::event(
                        "nvn_prefix_edge",
                        format_args!(
                            "edge=graphics-supply queue_identity={} reservation={} fragment={after} next_fragment={} drained={drained} batch={batch} programs={programs}",
                            queue.identity, prefix.reservation, prefix.ordinal,
                        ),
                    );
                    self.active = Some(prefix);
                    return Ok(Advance::Runnable);
                }
                self.active = Some(prefix);
            }
            let advance = self.active.as_mut().unwrap().drive(queue, gpu, ready)?;
            if !matches!(advance, Advance::Complete) {
                return Ok(advance);
            }
            let finished = self.active.take().unwrap();
            if supply_drained && !self.supplied_drained_head {
                prior_fragment = Some(finished.ordinal);
            }
            ready.completed(finished.native, queue, gpu)?;
            if gpu.completed_cut(ready) {
                return Ok(Advance::Runnable);
            }
        }
    }

    pub(super) fn cut(&mut self, query: &PoolUse<'_>) -> Result<Option<PoolIssue>, BootFault> {
        // Still-published prefixes are later than the active issue cursor.
        if let Some(issue) = self.reservation.cut(query)? {
            return Ok(Some(issue));
        }
        Ok(self.active.as_mut().and_then(|prefix| prefix.cut(query)))
    }
}
