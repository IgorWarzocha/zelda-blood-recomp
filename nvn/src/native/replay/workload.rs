//! Recording slices bound host work without waiting for physical completion.
use super::{Body, Error, Executor};
use crate::native::DeviceSession;
use std::time::{Duration, Instant};

const FEED_SLICE: Duration = Duration::from_millis(2);
const PREFILLED_SLICE: Duration = Duration::from_millis(6);
const LOAN_SLICE: Duration = Duration::from_millis(12);
pub(super) const COMMAND_LIMIT: usize = 2048;

impl Executor {
    pub(in crate::native) fn begin_recording_loan(&mut self, event_attention: u64) {
        self.workload.event_attention = event_attention;
        self.workload.loan_started = Instant::now();
    }

    pub(in crate::native) fn recording_attention_pending(&self, runtime: &DeviceSession) -> bool {
        self.workload.event_attention != runtime.event_attention_generation()
    }

    pub(super) fn recording_slice_reason(
        &mut self,
        runtime: &DeviceSession,
        commands: usize,
    ) -> Result<Option<&'static str>, Error> {
        self.workload.observe_submission(self.gpu.submitted());
        let reason = if commands >= COMMAND_LIMIT {
            Some("command-budget")
        } else if self.pending_readback_bytes() >= 32 * 1024 * 1024 {
            Some("readback-budget")
        } else if self.recording_attention_pending(runtime) {
            Some("event-attention")
        } else {
            self.workload.slice_reason(self.gpu.recorded(), || {
                self.gpu.graphics_has_unobserved_work()
            })
        };
        // Feeding the physical queue is not a publication or a new guest
        // admission. Keep this packet, writer epoch and cursor while its GPU
        // receipts accumulate. Hand off on real demand or the fairness limit.
        if reason == Some("feed-time")
            && self.workload.loan_started.elapsed() < LOAN_SLICE
            && self.gpu.recorded().is_some()
            && self.queued_input_scope.is_none()
            && self.recording_batch_allowed()
            && runtime.frame_dump.is_none()
            && !self.cpu_release_required(&super::ReplayProgress::Yielded("feed-time"))
            && self.open.publications.is_empty()
            && self.open.accepted.publications.is_empty()
            && !self
                .open
                .accepted
                .counters
                .iter()
                .any(|c| !c.reports.is_empty())
        {
            self.submit_owned_prefix("inline-gpu-feed")?;
            return Ok(self
                .recording_attention_pending(runtime)
                .then_some("event-attention"));
        }
        Ok(reason)
    }

    pub(super) fn note_guest_command(&mut self, command: &Body) {
        // Expanded mesh commands count in their continuation loops, not here.
        if matches!(
            command,
            Body::Draw(_)
                | Body::DrawIdx(_)
                | Body::DrawIdxInd(_)
                | Body::DrawMesh(_)
                | Body::Dispatch(_)
                | Body::DispatchInd(_)
        ) {
            self.note_guest_launch();
        }
    }

    pub(super) fn note_guest_launch(&mut self) {
        self.workload.observe_submission(self.gpu.submitted());
        self.workload.draws = self.workload.draws.saturating_add(1);
    }
}

pub(super) struct Workload {
    limit: u64,
    draw_limit: u64,
    draws: u64,
    submitted: Option<vk::Submitted>,
    recording_started: Option<Instant>,
    event_attention: u64,
    loan_started: Instant,
    yields: u64,
}

impl Workload {
    pub(super) fn from_env() -> Result<Self, Error> {
        let limit = match std::env::var("ZELDA_GPU_RECORDING_OPERATIONS") {
            Ok(value) => value.parse::<u64>().map_err(|_| {
                Error::Unsupported(
                    "ZELDA_GPU_RECORDING_OPERATIONS must be a nonnegative integer".into(),
                )
            })?,
            Err(std::env::VarError::NotPresent) => 2048,
            Err(error) => return Err(Error::Unsupported(error.to_string())),
        };
        let draw_limit = match std::env::var("ZELDA_GPU_SUBMIT_DRAWS") {
            Ok(value) => value.parse::<u64>().map_err(|_| {
                Error::Unsupported("ZELDA_GPU_SUBMIT_DRAWS must be a nonnegative integer".into())
            })?,
            Err(std::env::VarError::NotPresent) => 200,
            Err(error) => return Err(Error::Unsupported(error.to_string())),
        };
        eprintln!(
            "nvn: GPU feed every 2–6ms under the admitted packet; hand off at a feed boundary after 12ms or on publication/attention. Budgets: operations={limit} launches={draw_limit} (0=disabled), 2048 commands/mesh launches, 32 MiB readback"
        );
        Ok(Self {
            limit,
            draw_limit,
            draws: 0,
            submitted: None,
            recording_started: None,
            event_attention: 0,
            loan_started: Instant::now(),
            yields: 0,
        })
    }

    pub(super) fn observe_submission(&mut self, submitted: Option<vk::Submitted>) {
        // Sealed jobs still share one unaccepted submission. Native upload and
        // readback prefixes can accept it without passing through NVN's flush.
        if self.submitted != submitted {
            self.submitted = submitted;
            self.draws = 0;
            self.recording_started = None;
        }
    }

    fn slice_reason(
        &mut self,
        recorded: Option<vk::Recorded>,
        graphics_has_unobserved_work: impl FnOnce() -> bool,
    ) -> Option<&'static str> {
        let operations = recorded.map_or(0, |recorded| recorded.operations());
        // Keep the GPU fed while later commands are prepared on the CPU. This
        // clock spans sealed jobs until real enqueue, not physical completion;
        // only a completed guest command/mesh launch may cut its owned inputs.
        let recording_time = if let Some(started) = self.recording_started {
            Some(started.elapsed())
        } else if operations != 0 {
            self.recording_started = Some(Instant::now());
            Some(Duration::ZERO)
        } else {
            None
        };
        let reason = if self.limit != 0 && operations >= self.limit {
            "operation-budget"
        } else if self.draw_limit != 0 && self.draws >= self.draw_limit {
            "launch-budget"
        } else if recording_time.is_some_and(|elapsed| {
            // Don't split an otherwise GPU-only job merely to feed a queue
            // that already has work. A stale observation can only defer this
            // flush to the cap, not satisfy a dependency. Never poll Vulkan here.
            elapsed >= PREFILLED_SLICE || (elapsed >= FEED_SLICE && !graphics_has_unobserved_work())
        }) {
            "feed-time"
        } else {
            return None;
        };
        self.yields += 1;
        if self.yields.is_power_of_two() {
            eprintln!(
                "nvn: recording workload yield count={} actual_operations={} budget={} guest_draws_dispatches={} guest_budget={} host_recording_us={:?} reason={reason} body={recorded:x?}; seal/submit only, no physical or canonical completion inferred",
                self.yields,
                operations,
                self.limit,
                self.draws,
                self.draw_limit,
                recording_time.map(|elapsed| elapsed.as_micros())
            );
        }
        Some(reason)
    }
}
