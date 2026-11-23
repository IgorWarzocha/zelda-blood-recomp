//! Keep immediately ready Native prefixes together until a real issue cut.
//! Original completion identities and admitted owners remain with this prefix.
use super::*;
use crate::graphics::guest_memory::{GateInputs, IssuePreparation, PredicatePrefix};

// These bound retained ready work; they never delay publication until full.
// Fine-grained source publication can carry several original ends per program.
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
        batch: Batch,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
    ) -> Result<(), BootFault> {
        let programs = batch.lists.iter().map(|list| list.programs.len()).sum();
        if self.is_empty() {
            gpu.publish(&batch.end, queue.tail.clone())?;
            gpu.device.release_issue_owners(programs, batch.lists);
            return Ok(());
        }
        // The SDK owner excludes new observers. A previously observed end is
        // an exact cut; unobserved host fragment ends can share a later receipt.
        let observed = batch.end.has_observers();
        self.ends.push(batch.end);
        self.owners.extend(batch.lists);
        self.owned_programs += programs;
        if observed {
            flush(queue, gpu, self, "batch-observer")?;
        } else if self.programs.len() >= MAX_PROGRAMS || self.ends.len() >= MAX_PREFIXES {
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
        // This is a transport end, not an embedded fence. Holding the SDK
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
        if self.ends.len() >= MAX_PREFIXES {
            flush(queue, gpu, self, "ready-limit")?;
        }
        Ok(())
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
        debug_assert!(batch.ends.is_empty() && batch.owners.is_empty());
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
            std::mem::take(&mut batch.preparation),
            producer.as_ref(),
        )?
    };
    gpu.accepted_submission = true;
    trace_event_receipts(queue, batch, receipt.value(), "submitted");
    platform::frame_trace::event(
        "nvn_issue_cut",
        format_args!(
            "cause={cause} queue_identity={} batch={} programs={} fragment_ends={} retained_lists={} gpu_gates={} wait_producer={:?}",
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
        let receipt = gpu.device.defer_graphics_wait(&producer).map_err(fault)?;
        trace_event_receipts(queue, batch, receipt.value(), "deferred");
        platform::frame_trace::event(
            "nvn_issue_idle_wait",
            format_args!(
                "queue_identity={} producer={} receipt={} fragment_ends={}",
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
    gpu.device.release_issue_owners(
        std::mem::take(&mut batch.owned_programs),
        std::mem::take(&mut batch.owners),
    );
    Ok(())
}
