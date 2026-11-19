//! Issued tickets are distinct from physical completion and recording retirement.
mod completion;
mod epochs;
mod event_diagnostics;
mod prepare;
mod presentations;
mod pump;
mod shutdown;
mod snapshots;
mod visibility;
mod work;
mod writers;
use super::fast_map::FastMap;
use super::{Error, Runtime};
use crate::record::Body;
pub use completion::{CompletionResult, CompletionWork};
pub use prepare::{
    PreparationAnalysis, PreparationAnalyzed, PreparationCompletion, PreparationWork,
};
pub use shutdown::{ShutdownCompletion, ShutdownWork};
pub(in crate::native) use snapshots::root_receipt;
pub(in crate::native) use snapshots::{
    CapturedInputPart, Declarations, InputGeometry, NativeInputCut, NativeRoot, NativeRootFallback,
    NativeRootProof, NativeRootSelection, NativeRootSnapshot, PacketGpuInputs, SourceReceipt,
    StorageFailures, cpu_owned_root_bank,
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
pub use visibility::{
    CpuVisibilityAdmission, CpuVisibilityRelease, VisibilityCompletion, VisibilityWork,
};
pub use work::{ReplayCompletion, ReplayEpoch, ReplayWork};
pub(in crate::native) use writers::JoinedVisibility;
pub use writers::{CpuAccess, CpuAccessReservations};

enum BarrierScope {
    Queue,
    Ordered,
    ReplacedPool,
}

fn barrier_scope(name: &str) -> Option<BarrierScope> {
    match name {
        "nvnQueueFinalize" | "nvnQueueInitialize" => Some(BarrierScope::Queue),
        "nvnMemoryPoolInitialize" => Some(BarrierScope::ReplacedPool),
        "nvnMemoryPoolFinalize"
        | "nvnMemoryPoolMapVirtual"
        | "nvnWindowFinalize"
        | "nvnDeviceFinalize"
        | "nvnTextureWriteTexels"
        | "nvnTextureWriteTexelsStrided" => Some(BarrierScope::Ordered),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Scheduler {
    issued: u64,
    frontier: u64,
    done: BTreeSet<u64>,
    native_submitted: BTreeSet<u64>,
    queues: FastMap<u64, VecDeque<Job>>,
    deferred_presents: VecDeque<(u64, Job)>,
    queue_present_prerequisites: FastMap<u64, Vec<u64>>,
    present_prerequisites: std::collections::BTreeMap<u64, Vec<u64>>,
    last: FastMap<u64, u64>,
    preparing: FastMap<u64, prepare::Preparation>,
    next_prepare: u64,
    capturing: Option<(u64, u64)>,
    bindings: FastMap<u64, [[super::replay::Range; 18]; 8]>,
    storage_bindings: FastMap<u64, [[super::replay::Range; 16]; 8]>,
    program_bindings: FastMap<u64, [Option<u64>; 8]>,
    vertex_inputs: FastMap<u64, prepare::VertexInputs>,
    transfer_inputs: FastMap<u64, prepare::TransferInputs>,
    native_roots: FastMap<u64, prepare::NativeRootInputs>,
    storage_sources: std::sync::Arc<Mutex<snapshots::storage::Sources>>,
    visibility: std::sync::Arc<Mutex<snapshots::Visibility>>,
    queued_bytes: usize,
    completed_replay_epoch: u64,
    reclamation_generation: u64,
    completed_visibility: BTreeSet<u64>,
    native_cpu_accesses: FastMap<u64, CpuAccess>,
    in_flight: Option<ReplayEpoch>,
    in_flight_present: bool,
    recording_packet_epoch: Option<u64>,
    submitted: VecDeque<completion::SubmittedReplay>,
    cpu_visibility_followup: HashMap<u64, visibility::CpuVisibilityFollowup>,
    pub(in crate::native) recorded_faults: Vec<Arc<Mutex<super::replay::RecordedFaults>>>,
    submitted_bytes: u64,
    event_diagnostics: Mutex<event_diagnostics::State>,
    completion_in_flight: Option<ReplayEpoch>,
    completion_present: bool,
    writers: std::sync::Arc<writers::Coordinator>,
    pub(in crate::native) counters: std::sync::Arc<Mutex<super::replay::counter::Ledger>>,
    stopped: bool,
    pub(super) present_result: Option<super::present::Pending>,
}

struct Job {
    _texture_leases: crate::texture_lifetime::Leases,
    ticket: u64,
    kind: Kind,
    replay_writes: Option<work::ReplayWrites>,
    packet: snapshots::Packet,
    // Descriptor registrations are live pool bytes, resolved at actual use.
    // A CPU release may legitimately publish a slot after this job enqueues.
    modes: (bool, bool),
    // Presentation source resolution can suspend before any host side effect.
    // Keep the semantic job queued until its real canonical prefix completes.
    blocked: Option<ReplayEpoch>,
}
enum Kind {
    Commands {
        sequence: u64,
        commands: crate::recording::Commands,
        waits: Vec<u64>,
    },
    Present(super::present::Presentation),
}

impl Runtime {
    pub fn ticket_done(&self, ticket: u64) -> bool {
        self.asynchronous.present_ordered_ticket_done(ticket)
    }
    fn gpu_dependency_submitted(&self, ticket: u64) -> bool {
        self.ticket_done(ticket) || self.asynchronous.native_submitted.contains(&ticket)
    }
    pub(super) fn enqueue_queue_wait(&mut self, queue: u64, ticket: u64) -> Result<(), Error> {
        let sequence = self.recordings.issue_owned();
        self.issue(
            queue,
            Kind::Commands {
                sequence,
                commands: Default::default(),
                waits: vec![ticket],
            },
            Default::default(),
        )?;
        Ok(())
    }
    pub fn last_ticket(&self, queue: u64) -> u64 {
        self.asynchronous.last.get(&queue).copied().unwrap_or(0)
    }
    pub fn issued_ticket(&self) -> u64 {
        self.asynchronous.issued
    }
    fn issue(
        &mut self,
        queue: u64,
        kind: Kind,
        mut packet: snapshots::Packet,
    ) -> Result<u64, Error> {
        self.publish_cpu_sources();
        let modes = self.device_modes(queue)?;
        let future = match &kind {
            Kind::Commands { waits, .. } => waits.iter().any(|&t| t > self.asynchronous.issued),
            Kind::Present(_) => false,
        };
        if future {
            return Err(Error::Unsupported(
                "queue dependency is not an earlier issued ticket".into(),
            ));
        }
        let ticket = self
            .asynchronous
            .issued
            .checked_add(1)
            .ok_or(Error::Argument)?;
        packet.ticket = ticket;
        let queue_previous = self.asynchronous.last.get(&queue).copied().unwrap_or(0);
        match &kind {
            Kind::Commands {
                sequence, waits, ..
            } => platform::frame_trace::event(
                "job_enqueue",
                format_args!(
                    "queue={queue} ticket={ticket} queue_previous={queue_previous} sequence={sequence} waits={waits:?} packet_bytes={}",
                    packet.len()
                ),
            ),
            Kind::Present(present) => platform::frame_trace::event(
                "present_enqueue",
                format_args!(
                    "queue={queue} ticket={ticket} queue_previous={queue_previous} window={} source={}",
                    present.window,
                    present.texture.serial.value()
                ),
            ),
        }
        if ticket <= 8 || ticket % 128 == 0 {
            if let Kind::Commands { commands, .. } = &kind {
                let (blocks, bodies, capture, patched) = commands.stats();
                eprintln!(
                    "nvn: shared command recipes ticket={ticket} blocks={blocks} commands={bodies} capture_steps={capture} deferred_patches={patched}"
                );
            }
            let kind_name = match &kind {
                Kind::Commands { .. } => "commands",
                Kind::Present(_) => "present",
            };
            eprintln!(
                "nvn: async enqueue queue={queue:#x}, ticket={ticket}, kind={kind_name}, captured_input_bytes={}",
                packet.len()
            );
        }
        self.asynchronous
            .note_present_prerequisites(queue, ticket, &kind);
        self.asynchronous.issued = ticket;
        self.asynchronous.last.insert(queue, ticket);
        self.asynchronous.queued_bytes = self
            .asynchronous
            .queued_bytes
            .checked_add(packet.len())
            .ok_or(Error::Argument)?;
        self.asynchronous
            .queues
            .entry(queue)
            .or_default()
            .push_back(Job {
                _texture_leases: match &kind {
                    Kind::Commands { commands, .. } => commands.leases(&self.texture_owners),
                    Kind::Present(p) => self.texture_owners.lease([p.texture.serial.value()]),
                },
                ticket,
                kind,
                replay_writes: None,
                packet,
                modes,
                blocked: None,
            });
        self.write(
            queue.checked_add(24).ok_or(Error::Argument)?,
            &ticket.to_le_bytes(),
        )?;
        Ok(ticket)
    }
    pub(super) fn enqueue_present(
        &mut self,
        queue: u64,
        present: super::present::Presentation,
    ) -> Result<(), Error> {
        self.issue(queue, Kind::Present(present), Default::default())?;
        Ok(())
    }
    pub(super) fn reset_async_queue(&mut self, queue: u64) {
        self.discard_event_waits(Some(queue));
        self.asynchronous.bindings.remove(&queue);
        self.asynchronous.storage_bindings.remove(&queue);
        self.asynchronous.program_bindings.remove(&queue);
        self.asynchronous.vertex_inputs.remove(&queue);
        self.asynchronous.transfer_inputs.remove(&queue);
        self.asynchronous.last.remove(&queue);
        self.asynchronous.queue_present_prerequisites.remove(&queue);
        self.asynchronous.queues.remove(&queue);
    }
    /// A bounded queued-byte limit is backpressure only while some head can
    /// progress. Never deny the CPU that must publish an event release.
    pub fn replay_backpressure(&self) -> Result<bool, Error> {
        const LIMIT: usize = 64 * 1024 * 1024;
        if self.asynchronous.queued_bytes <= LIMIT {
            return Ok(false);
        }
        // Queued packets may share proven immutable storage sources. Charge
        // retained allocation bytes once, not their repeated logical binding
        // sizes; changed captures still consume the ordinary bounded budget.
        let mut sources = std::collections::HashSet::new();
        let mut retained = 0usize;
        for job in self.asynchronous.queues.values().flatten() {
            retained = retained.saturating_add(job.packet.retained_len(&mut sources));
            if retained > LIMIT {
                return Ok(self.completion_pending() || self.any_ready()?);
            }
        }
        Ok(false)
    }
    pub fn present_backpressure(&self) -> Result<bool, Error> {
        let presents = self
            .asynchronous
            .queues
            .values()
            .flat_map(|q| q.iter())
            .filter(|j| matches!(j.kind, Kind::Present(_)))
            .count();
        let presents = presents
            + self.asynchronous.deferred_presents.len()
            + usize::from(self.asynchronous.in_flight_present)
            + usize::from(self.asynchronous.completion_present)
            + self
                .asynchronous
                .submitted
                .iter()
                .filter(|s| s.present)
                .count();
        Ok(presents >= vk::MAX_PRESENTS_IN_FLIGHT
            && (self.completion_pending() || self.any_ready()?))
    }
    pub fn cancel_replay(&mut self) {
        assert!(
            self.asynchronous.in_flight.is_none(),
            "commit owned replay work before cancelling"
        );
        assert!(
            !self.completion_pending(),
            "drain submitted work before cancelling"
        );
        self.discard_event_waits(None);
        self.asynchronous.queues.clear();
        self.asynchronous.deferred_presents.clear();
        self.asynchronous.preparing.clear();
        self.asynchronous.queued_bytes = 0;
        self.asynchronous.in_flight_present = false;
        // No ticket/frontier, event word, or guest fence advances on stop.
    }
    /// Stop new recording admission and release deferred operand reservations.
    /// Already submitted writers still belong to the completion worker.
    pub fn stop_replay(&mut self) {
        self.cancel_compilation();
        self.asynchronous.stopped = true;
        self.asynchronous.preparing.clear();
    }
    /// Explicit lifecycle/CPU visibility operations wait on the order already
    /// issued at entry, never on an ever-growing queue.
    pub fn needs_visibility_barrier(name: &str) -> bool {
        barrier_scope(name).is_some()
    }

    pub fn visibility_barrier(&self, name: &str, queue: u64) -> Option<u64> {
        match barrier_scope(name)? {
            BarrierScope::Queue => Some(self.last_ticket(queue)),
            BarrierScope::Ordered => Some(self.issued_ticket()),
            BarrierScope::ReplacedPool => {
                self.pool_info(queue).is_ok().then(|| self.issued_ticket())
            }
        }
    }
    pub fn order_done(&self, ticket: u64) -> bool {
        self.asynchronous.frontier >= ticket
    }

    /// Acquire already published mapped bytes, not a memory access reservation.
    /// Guarded native reads and imported CPU copies retain CpuAccess admission;
    /// unguarded hosts retain renderer admission before this call. GPU release
    /// words still follow the corresponding fault-checked canonical stores.
    pub(super) fn cpu_read_completed(&mut self, address: u64, size: u64) -> Result<(), Error> {
        address.checked_add(size).ok_or(Error::Argument)?;
        self.ensure_replay_healthy()?;
        if self.renderer.as_ref().is_some_and(|r| !r.healthy()) {
            return Err(Error::Renderer(vk::Error::Device));
        }
        std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
        Ok(())
    }
}
