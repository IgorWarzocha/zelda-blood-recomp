//! Keep immediately ready Native prefixes together until a real issue cut.
//! Original completion identities and admitted owners remain with this prefix.
use super::*;
use crate::graphics::guest_memory::{GateInputs, IssuePreparation, PredicatePrefix, PreparedIssue};

struct PositionedEdge {
    at: usize,
    edge: super::events::Edge,
}

#[derive(Default)]
pub(super) struct Ready {
    pub programs: Vec<nvn::Program>,
    pub prefix: PredicatePrefix,
    ends: Vec<Issue>,
    owners: Vec<Arc<Native>>,
    owned_programs: usize,
    gpu_gates: usize,
    producer: Option<nvn::Submission>,
    streamed_head: bool,
    event_edges: Vec<PositionedEdge>,
    pub preparation: IssuePreparation,
}

impl Ready {
    pub fn new(workers: Option<Arc<nvn::RecordingPool>>) -> Self {
        Self {
            preparation: IssuePreparation::recording(workers),
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.programs.is_empty() && self.preparation.is_empty() && self.producer.is_none()
    }

    pub fn full(&self) -> bool {
        self.programs.len() >= nvn::CommandCapacity::current().ready_programs
    }

    fn prefixes_full(&self) -> bool {
        self.owners.len() + self.ends.len() >= nvn::CommandCapacity::current().ready_prefixes
    }

    pub fn push(&mut self, program: nvn::Program) {
        self.programs.push(program);
    }

    pub fn mark_event(&mut self, edge: super::events::Edge) {
        self.event_edges.push(PositionedEdge {
            at: self.programs.len(),
            edge,
        });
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
                false,
            )?,
            PreparedIssue::All
        ))
    }

    /// Advance the original input cursor. At most one ready head is issued
    /// before the usual semantic or capacity cut. The suffix retains the same
    /// programmes and original queue cursor, with no live input captured yet.
    pub fn prepare_for_suffix(
        &mut self,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<bool, BootFault> {
        if self.streamed_head || !gpu.device.can_offer_graphics_head() {
            return self.prepare(gpu);
        }
        match gpu.resources.prepare_issue_prefix(
            gpu.device,
            gpu.space,
            &self.programs,
            &mut self.preparation,
            self.producer.is_some(),
            true,
        )? {
            PreparedIssue::All => Ok(true),
            PreparedIssue::GuardedImage => Ok(false),
            PreparedIssue::Head { programs, groups } => {
                self.submit_head(queue, gpu, programs, groups)?;
                self.prepare(gpu)
            }
        }
    }

    fn submit_head(
        &mut self,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        programs: usize,
        groups: usize,
    ) -> Result<(), BootFault> {
        let producer = self.producer.take();
        let receipt = gpu.resources.submit_prepared_issue(
            gpu.device,
            gpu.space,
            self.preparation.take(),
            producer.as_ref(),
        )?;
        gpu.device.accept_graphics_head(&receipt);
        gpu.accepted_submission = true;
        let edges = self.event_edges.partition_point(|edge| {
            edge.at < programs || (edge.at == programs && edge.edge.signal_address().is_some())
        });
        trace_event_receipts(queue, &mut self.event_edges, edges, &receipt, "submitted");
        for edge in &mut self.event_edges {
            edge.at -= programs;
        }
        platform::frame_trace::event(
            "nvn_issue_cut",
            format_args!(
                "cause=ready-sealed-head queue_identity={} batch={} programs={programs} native_groups={groups} suffix_programs={} reservation_ends=0 retained_prefixes=0 gpu_gates={} wait_producer={:?} ready_slot_bytes={}",
                queue.identity,
                receipt.value(),
                self.programs.len() - programs,
                self.gpu_gates,
                producer.as_ref().map(nvn::Submission::value),
                self.programs.capacity() * size_of::<nvn::Program>(),
            ),
        );
        queue.tail = Some(receipt);
        drop(self.programs.drain(..programs));
        self.gpu_gates = 0;
        self.prefix = PredicatePrefix::default();
        self.streamed_head = true;
        Ok(())
    }

    pub fn push_gate(
        &mut self,
        body: nvn::Program,
        inputs: GateInputs,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        gpu.resources.accept_gpu_gated_draw(
            gpu.device,
            gpu.space,
            &mut self.preparation,
            &body,
            inputs,
        )?;
        self.programs.push(body);
        self.gpu_gates += 1;
        Ok(())
    }

    pub fn completed(
        &mut self,
        owner: Arc<Native>,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        self.owned_programs += owner.programs.len();
        self.owners.push(owner);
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
        if !self.owners.is_empty() {
            gpu.device.release_issue_owners(
                std::mem::take(&mut self.owned_programs),
                std::mem::take(&mut self.owners),
            );
        }
    }
}

pub(super) fn ready_prefix(
    list: &Native,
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

pub(super) fn flush(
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
    let prepared = batch.prepare_for_suffix(queue, gpu)?;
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
    trace_all_events(queue, batch, &receipt, "submitted");
    platform::frame_trace::event(
        "nvn_issue_cut",
        format_args!(
            "cause={cause} queue_identity={} batch={} programs={} reservation_ends={} retained_prefixes={} gpu_gates={} wait_producer={:?} ready_slot_bytes={}",
            queue.identity,
            receipt.value(),
            batch.programs.len(),
            batch.ends.len(),
            batch.owners.len(),
            batch.gpu_gates,
            producer.as_ref().map(nvn::Submission::value),
            batch.programs.capacity() * size_of::<nvn::Program>()
                + batch.ends.capacity() * size_of::<Issue>()
                + batch.owners.capacity() * size_of::<Arc<Native>>(),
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
    trace_all_events(queue, batch, &receipt, "deferred");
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

fn trace_all_events(queue: &Queue, ready: &mut Ready, receipt: &nvn::Submission, status: &str) {
    let count = ready.event_edges.len();
    trace_event_receipts(queue, &mut ready.event_edges, count, receipt, status);
}

fn trace_event_receipts(
    queue: &Queue,
    edges: &mut Vec<PositionedEdge>,
    count: usize,
    receipt: &nvn::Submission,
    status: &str,
) {
    // Only the last signal of a word can inherit the latest-word table entry.
    // Keep superseded occurrences in order without lending a later receipt.
    let mut last = std::collections::BTreeMap::new();
    for (index, PositionedEdge { edge, .. }) in edges[..count].iter().enumerate() {
        if let Some(address) = edge.signal_address() {
            last.insert(address, index);
        }
    }
    for (index, PositionedEdge { mut edge, .. }) in edges.drain(..count).enumerate() {
        let superseded = edge
            .signal_address()
            .is_some_and(|address| last[&address] != index);
        if !superseded {
            edge.accepted(receipt);
        }
        edge.report(
            "event-receipt",
            queue.identity,
            Some(receipt.value()),
            if superseded { "superseded" } else { status },
        );
    }
}

fn finish(queue: &Queue, gpu: &Gpu<'_>, batch: &mut Ready) -> Result<(), BootFault> {
    for end in batch.ends.drain(..) {
        gpu.publish(&end, queue.tail.clone())?;
    }
    batch.programs.clear();
    batch.gpu_gates = 0;
    batch.streamed_head = false;
    batch.prefix = PredicatePrefix::default();
    batch.retire_owners(gpu);
    Ok(())
}
