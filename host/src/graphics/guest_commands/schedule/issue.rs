//! Keep immediately ready Native prefixes together until a real issue cut.
//! Original completion identities and admitted owners remain with this prefix.
use super::*;
use crate::graphics::guest_memory::{GateInputs, IssuePreparation, PredicatePrefix};

// These bound retained ready work; they never delay publication until full.
// Host prefix owners and logical receipts may each outnumber native programs.
const MAX_PROGRAMS: usize = 512;
const MAX_PREFIXES: usize = 1024;

#[derive(Default)]
pub(super) struct Ready {
    pub programs: Vec<nvn::Program>,
    pub prefix: PredicatePrefix,
    ends: Vec<Issue>,
    owners: Vec<Arc<Native>>,
    owned_programs: usize,
    gpu_gates: usize,
    producer: Option<nvn::Submission>,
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
        self.programs.len() >= MAX_PROGRAMS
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
        pair: [nvn::Program; 2],
        inputs: GateInputs,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        gpu.resources.accept_gpu_gated_draw(
            gpu.device,
            gpu.space,
            &mut self.preparation,
            &pair,
            inputs,
        )?;
        self.programs.extend(pair);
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
        if self.full() || self.owners.len() + self.ends.len() >= MAX_PREFIXES {
            flush(queue, gpu, self, "ready-limit")?;
        }
        Ok(())
    }

    pub fn reservation_end(
        &mut self,
        end: &Issue,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        // This is the original queue end, not an embedded fence. Holding the SDK
        // owner excludes new observers; existing ones keep the original cut.
        // Queue FIFO and the ready-limit still bound the coalesced work.
        if end.has_observers() {
            flush(queue, gpu, self, "reservation-observer")?;
            return gpu.publish(end, queue.tail.clone());
        }
        if self.is_empty() {
            return gpu.publish(end, queue.tail.clone());
        }
        self.ends.push(end.clone());
        if self.owners.len() + self.ends.len() >= MAX_PREFIXES {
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
) -> Result<Option<Block>, BootFault> {
    while *program < end {
        let start = *program;
        *program += list.programs[start..end]
            .iter()
            .take_while(|p| !p.has_retained_preparation())
            .count();
        batch
            .programs
            .extend_from_slice(&list.programs[start..*program]);
        if *program == end {
            break;
        }
        match list.programs[*program].prepared() {
            Ok(Some(ready)) => {
                batch.push(ready);
                *program += 1;
            }
            Ok(None) => {
                flush(queue, gpu, batch, "recording-pending")?;
                return Ok(Some(Block::Issue(
                    "retained-recording",
                    list.programs[*program].lifetime_key().0,
                )));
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
    let producer = batch.producer.take();
    let receipt = if batch.programs.is_empty() && batch.preparation.is_empty() {
        gpu.device
            .queue_wait(
                producer
                    .as_ref()
                    .expect("non-empty issue has work or a wait"),
            )
            .map_err(fault)?
    } else {
        gpu.resources.submit_issue_on(
            gpu.device,
            gpu.space,
            &batch.programs,
            batch.preparation.take(),
            producer.as_ref(),
        )?
    };
    gpu.accepted_submission = true;
    trace_event_receipts(queue, batch, receipt.value(), "submitted");
    platform::frame_trace::event(
        "nvn_issue_cut",
        format_args!(
            "cause={cause} queue_identity={} batch={} programs={} reservation_ends={} retained_prefixes={} gpu_gates={} wait_producer={:?}",
            queue.identity,
            receipt.value(),
            batch.programs.len(),
            batch.ends.len(),
            batch.owners.len(),
            batch.gpu_gates,
            producer.as_ref().map(nvn::Submission::value),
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
    if batch.programs.is_empty()
        && batch.preparation.is_empty()
        && let Some(producer) = batch.producer.take()
    {
        let receipt = gpu
            .device
            .defer_graphics_wait(&producer, queue.tail.as_ref())
            .map_err(fault)?;
        trace_event_receipts(queue, batch, receipt.value(), "deferred");
        platform::frame_trace::event(
            "nvn_issue_idle_wait",
            format_args!(
                "queue_identity={} producer={} receipt={} reservation_ends={}",
                queue.identity,
                producer.value(),
                receipt.value(),
                batch.ends.len(),
            ),
        );
        queue.tail = Some(receipt);
        return finish(queue, gpu, batch);
    }
    flush(queue, gpu, batch, "queue-idle")
}

fn trace_event_receipts(queue: &Queue, ready: &mut Ready, receipt: u64, status: &str) {
    for edge in ready.event_edges.drain(..) {
        edge.report("event-receipt", queue.identity, Some(receipt), status);
    }
}

fn finish(queue: &Queue, gpu: &Gpu<'_>, batch: &mut Ready) -> Result<(), BootFault> {
    for end in batch.ends.drain(..) {
        gpu.publish(&end, queue.tail.clone())?;
    }
    batch.programs.clear();
    batch.gpu_gates = 0;
    batch.prefix = PredicatePrefix::default();
    batch.retire_owners(gpu);
    Ok(())
}
