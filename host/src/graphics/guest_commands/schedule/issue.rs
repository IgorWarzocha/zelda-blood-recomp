//! Keep immediately ready Native prefixes together until a real issue cut.
//! Original completion identities and admitted owners remain with this prefix.
use super::*;
use crate::graphics::guest_memory::{GateInputs, IssuePreparation, PredicatePrefix};

#[derive(Default)]
pub(super) struct Ready {
    pub programs: Vec<nvn::Program>,
    pub prefix: PredicatePrefix,
    ends: Vec<Issue>,
    owners: Vec<Arc<Native>>,
    owned_programs: usize,
    gpu_gates: usize,
    producer: Option<nvn::Submission>,
    supply_probed: bool,
    pub(super) event_edges: Vec<super::events::Edge>,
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
        gpu.resources.prepare_issue_prefix(
            gpu.device,
            gpu.space,
            &self.programs,
            &mut self.preparation,
            self.producer.is_some(),
        )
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

    /// Submit a closed original prefix when our last accepted graphics tail
    /// has retired. This is not a fill threshold or a recorder join.
    pub fn supply(&mut self, queue: &mut Queue, gpu: &mut Gpu<'_>) -> Result<(), BootFault> {
        if self.supply_probed && !gpu.device.observed_graphics_tail_complete() {
            return Ok(());
        }
        let groups = self.preparation.closed_ready(self.programs.len());
        if groups == 0 {
            return Ok(());
        }
        let refresh = !std::mem::replace(&mut self.supply_probed, true);
        let (submitted, completed) = gpu
            .device
            .graphics_supply_progress(refresh)
            .map_err(fault)?;
        let publish = completed >= submitted;
        platform::frame_trace::event(
            "nvn_supply_frontier",
            format_args!(
                "queue_identity={} programs={} native_groups={groups} submitted={submitted} completed={completed} refresh={refresh} publish={publish}",
                queue.identity,
                self.programs.len(),
            ),
        );
        if publish {
            flush_cut(queue, gpu, self, "ready-graphics-tail", true)?;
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
    flush_cut(queue, gpu, batch, cause, false)
}

fn flush_cut(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    batch: &mut Ready,
    cause: &'static str,
    prepared: bool,
) -> Result<(), BootFault> {
    if batch.is_empty() {
        batch.retire_owners(gpu);
        return Ok(());
    }
    if batch.wait_only() {
        return defer_wait(queue, gpu, batch, cause);
    }
    let producer = batch.producer.take();
    let input = batch.preparation.take();
    let receipt = if prepared {
        gpu.resources
            .submit_prepared_issue(gpu.device, gpu.space, input, producer.as_ref())?
    } else {
        gpu.resources.submit_issue_on(
            gpu.device,
            gpu.space,
            &batch.programs,
            input,
            producer.as_ref(),
        )?
    };
    gpu.accepted_submission = true;
    trace_event_receipts(queue, batch, &receipt, "submitted");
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
    trace_event_receipts(queue, batch, &receipt, "deferred");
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

fn trace_event_receipts(queue: &Queue, ready: &mut Ready, receipt: &nvn::Submission, status: &str) {
    // Only the last signal of a word can inherit the latest-word table entry.
    // Keep superseded occurrences in order without lending a later receipt.
    let mut last = std::collections::BTreeMap::new();
    for (index, edge) in ready.event_edges.iter().enumerate() {
        if let Some(address) = edge.signal_address() {
            last.insert(address, index);
        }
    }
    for (index, mut edge) in ready.event_edges.drain(..).enumerate() {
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
    batch.supply_probed = false;
    batch.prefix = PredicatePrefix::default();
    batch.retire_owners(gpu);
    Ok(())
}
