//! Keep immediately ready Native prefixes together in one device-level batch
//! until a real issue cut. Original completion identities and admitted owners
//! remain with this prefix across interleaving guest queues on timeline=1.
use super::*;
use crate::graphics::guest_commands::{list::Native, queue::ReadyRun};
use crate::graphics::guest_memory::{
    BoundGate, IssuePreparation, PoolUse, PredicatePrefix, PreparedIssue,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Ready {
    pub programs: Vec<nvn::Program>,
    pub prefix: PredicatePrefix,
    pub(super) ends: Vec<Issue>,
    participating: Vec<u64>,
    pending_tails: Vec<(u64, nvn::Submission)>,
    pub(in crate::graphics::guest_commands) last_tail: Option<nvn::Submission>,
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
    pub(super) has_observed_end: bool,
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

    pub fn note_queue(&mut self, address: u64) {
        if !self.participating.contains(&address) {
            self.participating.push(address);
        }
    }

    pub(in crate::graphics::guest_commands) fn has_queue(&self, address: u64) -> bool {
        !self.is_empty() && self.participating.contains(&address)
    }

    pub(in crate::graphics::guest_commands) fn push_observed_end(
        &mut self,
        address: u64,
        end: Issue,
    ) {
        self.note_queue(address);
        self.has_observed_end = true;
        self.ends.push(end);
    }

    pub(super) fn apply_pending_tails(&mut self, queues: &mut BTreeMap<u64, Queue>) {
        for (address, receipt) in self.pending_tails.drain(..) {
            if let Some(queue) = queues.get_mut(&address) {
                queue.tail = Some(receipt);
            }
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

    pub(in crate::graphics::guest_commands) fn gpu_idle(
        &self,
        tail: Option<&nvn::Submission>,
    ) -> Result<bool, BootFault> {
        let tail = tail.or(self.last_tail.as_ref());
        match tail {
            None => Ok(true),
            Some(receipt) => receipt.completed().map_err(fault),
        }
    }

    pub(super) fn gpu_feed_expired(
        &self,
        tail: Option<&nvn::Submission>,
    ) -> Result<bool, BootFault> {
        const WATERMARK: Duration = Duration::from_micros(250);
        let Some(opened) = self.opened_at else {
            return Ok(false);
        };
        if opened.elapsed() < WATERMARK {
            return Ok(false);
        }
        self.gpu_idle(tail)
    }

    /// Flush a ready prefix during long single-queue sweeps before the GPU
    /// drains its previous batch and stalls idle waiting on remaining CPU work.
    pub(super) fn should_feed_gpu(
        &self,
        tail: Option<&nvn::Submission>,
    ) -> Result<Option<&'static str>, BootFault> {
        if self.programs.len() >= 48 {
            return Ok(Some("prefix-watermark"));
        }
        let Some(opened) = self.opened_at else {
            return Ok(None);
        };
        if self.programs.len() >= 16 && opened.elapsed() >= Duration::from_millis(4) {
            return Ok(Some("prefix-feed"));
        }
        if self.programs.len() >= 8
            && opened.elapsed() >= Duration::from_millis(1)
            && self.gpu_idle(tail)?
        {
            return Ok(Some("gpu-idle-kick"));
        }
        Ok(None)
    }

    /// Arm a pool-retirement cut if any unsubmitted program parked in Ready
    /// still references this closing pool, and request an immediate flush.
    pub(super) fn cut(&mut self, query: &PoolUse<'_>) -> Option<PoolIssue> {
        if !self.programs.iter().any(|p| p.refers_to(query)) {
            return None;
        }
        let issue = Issue::pending();
        self.ends.push(issue.clone());
        self.has_observed_end = true;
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

    /// Keep fence and reservation ends in the unified DeviceBatch so a
    /// consuming queue in the same sweep observes them in FIFO order without
    /// forcing an intermediate Vulkan submit. Observed ends flush before park.
    pub fn reservation_end(
        &mut self,
        end: &Issue,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        if self.is_empty() {
            return gpu.publish(end, queue.tail.clone());
        }
        self.note_queue(queue.address);
        if end.has_observers() {
            self.has_observed_end = true;
            gpu.woke_sync_consumer = true;
        }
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
        let ready_cap = nvn::CommandCapacity::current().ready_programs;
        let limit = end.min(start + ready_cap.saturating_sub(batch.programs.len()).max(1));
        *program += list.programs[start..limit]
            .iter()
            .take_while(|p| !p.has_retained_preparation())
            .count();
        if *program > start {
            batch.note_queue(queue.address);
            batch
                .programs
                .extend_from_slice(&list.programs[start..*program]);
            batch.mark_opened();
        }
        if batch.full() {
            flush(queue, gpu, batch, "ready-limit")?;
            return Ok(Some(Advance::Runnable));
        }
        if *program == end {
            break;
        }
        match list.programs[*program].prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
            Ok(Some(ready)) => {
                batch.note_queue(queue.address);
                batch.push(ready);
                *program += 1;
            }
            Ok(None) => {
                if !batch.is_empty()
                    && (batch.programs.len() >= 48 || batch.gpu_idle(queue.tail.as_ref())?)
                {
                    flush(queue, gpu, batch, "recording-pending")?;
                }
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
        return defer_wait(Some(queue), gpu, batch, cause);
    }
    let receipt = submit_batch(Some(queue.identity), gpu, batch, cause)?;
    queue.tail = Some(receipt.clone());
    record_other_tails(Some(queue.address), batch, &receipt);
    finish(&receipt, gpu, batch)
}

pub(super) fn flush_device(
    queues: &mut BTreeMap<u64, Queue>,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
    cause: &'static str,
) -> Result<bool, BootFault> {
    batch.apply_pending_tails(queues);
    if batch.is_empty() {
        batch.retire_owners(gpu);
        return Ok(false);
    }
    if batch.wait_only() {
        defer_wait(None, gpu, batch, cause)?;
        batch.apply_pending_tails(queues);
        return Ok(true);
    }
    let receipt = submit_batch(None, gpu, batch, cause)?;
    for address in batch.participating.drain(..) {
        if let Some(queue) = queues.get_mut(&address) {
            queue.tail = Some(receipt.clone());
        }
    }
    finish(&receipt, gpu, batch)?;
    Ok(true)
}

fn submit_batch(
    queue_identity: Option<u32>,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
    cause: &'static str,
) -> Result<nvn::Submission, BootFault> {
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
            queue_identity.unwrap_or(0),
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
    Ok(receipt)
}

fn record_other_tails(current: Option<u64>, batch: &mut Ready, receipt: &nvn::Submission) {
    for address in batch.participating.drain(..) {
        if Some(address) != current {
            batch.pending_tails.push((address, receipt.clone()));
        }
    }
}

fn defer_wait(
    queue: Option<&mut Queue>,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
    cause: &'static str,
) -> Result<(), BootFault> {
    let producer = batch.producer.take().expect("wait-only prefix");
    let predecessor = queue
        .as_deref()
        .and_then(|q| q.tail.as_ref())
        .or(batch.last_tail.as_ref());
    let receipt = gpu
        .device
        .defer_graphics_wait(&producer, predecessor)
        .map_err(fault)?;
    let (identity, current) = match queue {
        Some(queue) => {
            queue.tail = Some(receipt.clone());
            (queue.identity, Some(queue.address))
        }
        None => (0, None),
    };
    platform::frame_trace::event(
        "nvn_issue_idle_wait",
        format_args!(
            "queue_identity={} producer={} receipt={} reservation_ends={} cause={cause}",
            identity,
            producer.value(),
            receipt.value(),
            batch.ends.len(),
        ),
    );
    record_other_tails(current, batch, &receipt);
    finish(&receipt, gpu, batch)
}

fn finish(receipt: &nvn::Submission, gpu: &Gpu<'_>, batch: &mut Ready) -> Result<(), BootFault> {
    batch.last_tail = Some(receipt.clone());
    let had_event_signal = batch.has_event_signal;
    for end in batch.ends.drain(..) {
        gpu.publish(&end, Some(receipt.clone()))?;
    }
    if had_event_signal {
        gpu.wake.notify();
    }
    batch.programs.clear();
    batch.gpu_gates = 0;
    batch.has_scene_op = false;
    batch.has_event_signal = false;
    batch.has_observed_end = false;
    batch.flush_requested = false;
    batch.opened_at = None;
    batch.prefix = PredicatePrefix::default();
    batch.retire_owners(gpu);
    Ok(())
}
