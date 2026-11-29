//! Keep immediately ready Native prefixes together until a real issue cut.
//! Original completion identities and admitted owners remain with this prefix.
use super::*;
use crate::graphics::guest_commands::{list::Native, queue::ReadyRun};
use crate::graphics::guest_memory::{
    BoundGate, IssuePreparation, PoolUse, PredicatePrefix, PreparedIssue,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Ready {
    pub programs: Vec<nvn::Program>,
    pub prefix: PredicatePrefix,
    ends: Vec<Issue>,
    retained: Vec<Arc<Native>>,
    owned_programs: Vec<nvn::Program>,
    owned_points: Vec<(usize, Point)>,
    completed_programs: usize,
    completed_spans: usize,
    gpu_gates: usize,
    producer: Option<nvn::Submission>,
    pub preparation: IssuePreparation,
    has_workers: bool,
    pub(super) has_scene_op: bool,
    pub(super) has_event_signal: bool,
    pub(super) flush_requested: bool,
    opened_at: Option<Instant>,
}

impl Ready {
    pub(super) fn ensure_workers(&mut self, workers: Option<&Arc<nvn::RecordingPool>>) {
        if !self.has_workers
            && self.preparation.is_empty()
            && let Some(pool) = workers
        {
            self.preparation = IssuePreparation::recording(Some(pool.clone()));
            self.has_workers = true;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.programs.is_empty() && self.preparation.is_empty() && self.producer.is_none()
    }

    pub fn full(&self) -> bool {
        self.programs.len() >= nvn::CommandCapacity::current().ready_programs
    }

    fn prefixes_full(&self) -> bool {
        self.completed_spans + self.ends.len() >= nvn::CommandCapacity::current().ready_prefixes
    }

    fn mark_opened(&mut self) {
        if self.opened_at.is_none() && !self.programs.is_empty() {
            self.opened_at = Some(Instant::now());
        }
    }

    pub fn push(&mut self, program: nvn::Program) {
        self.programs.push(program);
        self.mark_opened();
    }

    pub(super) fn contains_end(&self, target: &Issue) -> bool {
        let key = target.trace_key();
        self.ends.iter().any(|end| end.trace_key() == key)
    }

    pub(super) fn gpu_feed_expired(
        &self,
        tail: Option<&nvn::Submission>,
    ) -> Result<bool, BootFault> {
        const WATERMARK: Duration = Duration::from_millis(3);
        let Some(opened) = self.opened_at else {
            return Ok(false);
        };
        if opened.elapsed() < WATERMARK {
            return Ok(false);
        }
        let gpu_idle = match tail {
            None => true,
            Some(receipt) => receipt.completed().map_err(fault)?,
        };
        Ok(gpu_idle)
    }

    /// Arm a pool-retirement cut if any unsubmitted program parked in Ready
    /// still references this closing pool, and request an immediate flush.
    pub(super) fn cut(&mut self, query: &PoolUse<'_>) -> Option<PoolIssue> {
        if !self.programs.iter().any(|p| p.refers_to(query)) {
            return None;
        }
        let issue = Issue::pending();
        self.ends.push(issue.clone());
        self.flush_requested = true;
        Some(PoolIssue::from_issue(issue))
    }

    pub fn wait_after(&mut self, receipt: nvn::Submission) {
        debug_assert!(self.is_empty());
        self.producer = Some(receipt);
    }

    pub fn wait_only(&self) -> bool {
        self.producer.is_some() && self.programs.is_empty() && self.preparation.is_empty()
    }

    /// Two qualified waits with no intervening work share one memory edge.
    /// Compare values only on the same original timeline.
    pub fn join_wait(&mut self, producer: &nvn::Submission) -> bool {
        if !self.wait_only() {
            return false;
        }
        let prior = self.producer.as_mut().unwrap();
        if !prior.same_timeline(producer) {
            return false;
        }
        if producer.value() > prior.value() {
            *prior = producer.clone();
        }
        true
    }

    /// Lend an accepted sync/event dependency to the original next command.
    /// An unready guarded image import requires the normal earlier cut.
    pub fn retain_wait(
        &mut self,
        gpu: &mut Gpu<'_>,
        receipt: &nvn::Submission,
    ) -> Result<bool, BootFault> {
        if self.is_empty() {
            self.wait_after(receipt.clone());
            return Ok(true);
        }
        if self.wait_only() {
            return Ok(self.join_wait(receipt));
        }
        if !self.prepare(gpu)? || self.preparation.is_empty() {
            return Ok(false);
        }
        self.preparation.wait_before_suffix(receipt.clone());
        Ok(true)
    }

    pub fn prepare(&mut self, gpu: &mut Gpu<'_>) -> Result<bool, BootFault> {
        Ok(matches!(
            gpu.resources.prepare_issue_prefix(
                gpu.device,
                gpu.space,
                &self.programs,
                &mut self.preparation,
                self.producer.is_some(),
            )?,
            PreparedIssue::All
        ))
    }

    pub fn push_gate(&mut self, bound: BoundGate, gpu: &mut Gpu<'_>) -> Result<(), BootFault> {
        let body = gpu.resources.accept_gpu_gated_draw(
            gpu.device,
            gpu.space,
            &mut self.preparation,
            bound,
        )?;
        self.programs.push(body);
        self.mark_opened();
        self.gpu_gates += 1;
        Ok(())
    }

    pub fn completed(
        &mut self,
        run: &mut ReadyRun,
        remaining_syncs: usize,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        self.completed_programs += run.consume(
            remaining_syncs,
            &mut self.owned_programs,
            &mut self.owned_points,
            &mut self.retained,
        );
        self.completed_spans += 1;
        if self.full() || self.prefixes_full() {
            flush(queue, gpu, self, "ready-limit")?;
        }
        Ok(())
    }

    /// A dead superseded sync occurrence has no external observer. Its
    /// receipt may retire with the ready prefix. Live fences and queue ends
    /// still publish at their exact original command boundary.
    pub fn reservation_end(
        &mut self,
        end: &Issue,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        // Holding the SDK owner excludes new observers; existing ones keep
        // their original cut. Queue FIFO and ready-limit bound coalesced work.
        if end.has_observers() {
            flush(queue, gpu, self, "reservation-observer")?;
            return gpu.publish(end, queue.tail.clone());
        }
        if self.is_empty() {
            return gpu.publish(end, queue.tail.clone());
        }
        // No observer can acquire this particular Issue after its owning
        // reservation/sync occurrence is released. The original effect is
        // already admitted; only unobserved bookkeeping shares the tail.
        self.ends.push(end.clone());
        if self.prefixes_full() {
            flush(queue, gpu, self, "ready-limit")?;
        }
        Ok(())
    }

    pub fn retire_owners(&mut self, gpu: &Gpu<'_>) {
        debug_assert!(self.is_empty() && self.ends.is_empty());
        if self.completed_spans != 0 {
            self.completed_spans = 0;
            gpu.device.release_issue_owners(
                std::mem::take(&mut self.completed_programs),
                (
                    std::mem::take(&mut self.owned_programs),
                    std::mem::take(&mut self.owned_points),
                    std::mem::take(&mut self.retained),
                ),
            );
        }
    }
}

pub(super) fn ready_prefix(
    list: Commands<'_>,
    program: &mut usize,
    end: usize,
    batch: &mut Ready,
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
) -> Result<Option<Advance>, BootFault> {
    while *program < end {
        if batch.full() {
            flush(queue, gpu, batch, "ready-limit")?;
            return Ok(Some(Advance::Runnable));
        }
        let start = *program;
        let limit =
            end.min(start + nvn::CommandCapacity::current().ready_programs - batch.programs.len());
        *program += list.programs[start..limit]
            .iter()
            .take_while(|p| !p.has_retained_preparation())
            .count();
        batch
            .programs
            .extend_from_slice(&list.programs[start..*program]);
        batch.mark_opened();
        if batch.full() {
            flush(queue, gpu, batch, "ready-limit")?;
            return Ok(Some(Advance::Runnable));
        }
        if *program == end {
            break;
        }
        match list.programs[*program].prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
            Ok(Some(ready)) => {
                batch.push(ready);
                *program += 1;
            }
            Ok(None) => {
                flush(queue, gpu, batch, "recording-pending")?;
                return Ok(Some(Advance::Blocked(Block::Issue(
                    "retained-recording",
                    list.programs[*program].lifetime_key().0,
                ))));
            }
            Err(error) => {
                flush(queue, gpu, batch, "recording-error")?;
                return Err(fault(error));
            }
        }
    }
    Ok(None)
}

pub(in crate::graphics::guest_commands) fn flush(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
    cause: &'static str,
) -> Result<(), BootFault> {
    if batch.is_empty() {
        batch.retire_owners(gpu);
        return Ok(());
    }
    if batch.wait_only() {
        return defer_wait(queue, gpu, batch, cause);
    }
    let prepared = batch.prepare(gpu)?;
    let producer = batch.producer.take();
    let input = batch.preparation.take();
    let receipt = if prepared {
        gpu.resources
            .submit_prepared_issue(gpu.device, gpu.space, input, producer.as_ref())?
    } else {
        gpu.resources.submit_after_guarded_image(
            gpu.device,
            gpu.space,
            &batch.programs,
            input,
            producer.as_ref(),
        )?
    };
    gpu.accepted_submission = true;
    platform::frame_trace::event(
        "nvn_issue_cut",
        format_args!(
            "cause={cause} queue_identity={} batch={} programs={} reservation_ends={} retained_prefixes={} gpu_gates={} wait_producer={:?} ready_slot_bytes={}",
            queue.identity,
            receipt.value(),
            batch.programs.len(),
            batch.ends.len(),
            batch.completed_spans,
            batch.gpu_gates,
            producer.as_ref().map(nvn::Submission::value),
            batch.programs.capacity() * size_of::<nvn::Program>()
                + batch.ends.capacity() * size_of::<Issue>()
                + batch.retained.capacity() * size_of::<Arc<Native>>()
                + batch.owned_programs.capacity() * size_of::<nvn::Program>()
                + batch.owned_points.capacity() * size_of::<(usize, Point)>(),
        ),
    );
    queue.tail = Some(receipt);
    finish(queue, gpu, batch)
}

pub(super) fn idle(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
) -> Result<(), BootFault> {
    flush(queue, gpu, batch, "queue-idle")
}

fn defer_wait(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
    cause: &'static str,
) -> Result<(), BootFault> {
    let producer = batch.producer.take().expect("wait-only prefix");
    let receipt = gpu
        .device
        .defer_graphics_wait(&producer, queue.tail.as_ref())
        .map_err(fault)?;
    platform::frame_trace::event(
        "nvn_issue_idle_wait",
        format_args!(
            "queue_identity={} producer={} receipt={} reservation_ends={} cause={cause}",
            queue.identity,
            producer.value(),
            receipt.value(),
            batch.ends.len(),
        ),
    );
    queue.tail = Some(receipt);
    finish(queue, gpu, batch)
}

fn finish(queue: &Queue, gpu: &Gpu<'_>, batch: &mut Ready) -> Result<(), BootFault> {
    for end in batch.ends.drain(..) {
        gpu.publish(&end, queue.tail.clone())?;
    }
    batch.programs.clear();
    batch.gpu_gates = 0;
    batch.has_scene_op = false;
    batch.has_event_signal = false;
    batch.flush_requested = false;
    batch.opened_at = None;
    batch.prefix = PredicatePrefix::default();
    batch.retire_owners(gpu);
    Ok(())
}
