//! Physical proof and canonical publication run independently of the renderer.
//! Returning a recording loan never retires a guest ticket or a CPU lease.
use super::*;
use crate::native::DeviceSession;

mod receipt;
pub(super) use receipt::{Origin, SubmittedReplay};

#[must_use]
pub struct CompletionWork {
    runtime: DeviceSession,
    submitted: SubmittedReplay,
    wait: bool,
}

#[must_use]
pub struct CompletionResult {
    work: CompletionWork,
    result: Result<bool, Error>,
    cpu_publications: bool,
}

impl CompletionWork {
    pub fn execute(mut self) -> CompletionResult {
        // Counters are consumed by execute; discover CPU registry owners
        // before that. GPU-only prefixes still need physical and fault proof.
        let cpu_publications = self.submitted.origin.is_cpu()
            || !self.submitted.prefix.effects.publications.is_empty()
            || !self.submitted.prefix.effects.events.is_empty()
            || self.submitted.origin.presentation().is_some()
            || self
                .submitted
                .prefix
                .effects
                .counters
                .iter()
                .any(|counter| !counter.reports.is_empty());
        let _trace = platform::frame_trace::Span::begin(
            "completion",
            format_args!(
                "ticket={} epoch={} token={:?} wait={}",
                self.submitted.ticket(),
                self.submitted.epoch.0,
                self.submitted.prefix.token,
                self.wait
            ),
        );
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut timing = crate::native::replay::phase_profile::Span::begin(
                    "completion-prefix",
                    "hardware-proof",
                );
                let hardware_wait_started = std::time::Instant::now();
                let trace = platform::frame_trace::Span::begin(
                    "physical_proof",
                    format_args!(
                        "ticket={} epoch={} token={:?} wait={}",
                        self.submitted.ticket(),
                        self.submitted.epoch.0,
                        self.submitted.prefix.token,
                        self.wait
                    ),
                );
                let completed = if let Some(token) = self.submitted.prefix.token {
                    let completed = if self.wait {
                        Some(self.submitted.prefix.waiter.wait(token).map_err(|error| {
                        crate::native::replay::storage_fault::Submitted::pending_native_contexts(
                            &self.submitted.prefix.effects.faults, Error::Renderer(error),
                        )
                    })?)
                    } else {
                        self.submitted.prefix.waiter.poll().map_err(|error| {
                        crate::native::replay::storage_fault::Submitted::pending_native_contexts(
                            &self.submitted.prefix.effects.faults, Error::Renderer(error),
                        )
                    })?
                    };
                    if !completed.is_some_and(|completed| completed.covers(token)) {
                        return Ok(false);
                    }
                    completed
                } else {
                    None
                };
                drop(trace);
                platform::frame_trace::event(
                    "physical_observed",
                    format_args!(
                        "ticket={} epoch={} completed={completed:?}",
                        self.submitted.ticket(),
                        self.submitted.epoch.0
                    ),
                );
                // The player's fence field is actual completion-worker host wait,
                // not queue residence, canonical retile time or hardware GPU busy.
                let hardware_wait_ns = if self.submitted.prefix.token.is_some() {
                    hardware_wait_started
                        .elapsed()
                        .as_nanos()
                        .min(u64::MAX as u128) as u64
                } else {
                    0
                };
                self.runtime.ensure_replay_healthy()?;
                timing.advance("canonical-validation");
                let scoped_buffers = self.submitted.prefix.joined_visibility.is_some()
                    && self
                        .submitted
                        .prefix
                        .effects
                        .publications
                        .iter()
                        .all(|write| write.is_buffer());
                if !self.submitted.prefix.effects.canonical
                    && ((!scoped_buffers && !self.submitted.prefix.effects.publications.is_empty())
                        || !self.submitted.prefix.effects.events.is_empty()
                        || self.submitted.origin.finishes_job()
                        || self.submitted.origin.presentation().is_some())
                {
                    return Err(Error::Argument);
                }
                if completed.is_none()
                    && (!self.submitted.prefix.effects.publications.is_empty()
                        || !self.submitted.prefix.effects.faults.is_empty())
                {
                    return Err(Error::Argument);
                }
                if let Some(completed) = completed {
                    timing.advance("GPU-fault-verdicts");
                    let trace = platform::frame_trace::Span::begin(
                        "completion_faults",
                        format_args!(
                            "ticket={} epoch={} tickets={}",
                            self.submitted.ticket(),
                            self.submitted.epoch.0,
                            self.submitted.prefix.effects.faults.len()
                        ),
                    );
                    let count = crate::native::replay::storage_fault::Submitted::validate_prefix(
                        &self.submitted.prefix.effects.faults,
                        &completed,
                    )?;
                    // Physical verdicts may complete on an internal prefix. This
                    // does not publish canonical bytes or advance any guest epoch.
                    self.runtime
                        .complete_fault_checks(self.submitted.epoch, count)?;
                    if self.submitted.prefix.joined_visibility.is_some()
                        && !self
                            .runtime
                            .fault_checks_done_through(Some(self.submitted.epoch))?
                    {
                        return Err(Error::Argument
                            .context("joined CPU visibility has unresolved GPU faults"));
                    }
                    drop(trace);
                    timing.advance("ordered-canonical-publication");
                    let trace = platform::frame_trace::Span::begin(
                        "completion_canonical",
                        format_args!(
                            "ticket={} epoch={} publications={}",
                            self.submitted.ticket(),
                            self.submitted.epoch.0,
                            self.submitted.prefix.effects.publications.len()
                        ),
                    );
                    crate::native::replay::canonical::apply_prefix(
                        &self.submitted.prefix.effects.publications,
                        &self.runtime,
                        &completed,
                    )?;
                    drop(trace);
                    crate::native::replay::textures::traffic::completed(completed);
                }
                timing.advance("counter-events");
                let trace = platform::frame_trace::Span::begin(
                    "completion_cpu_results",
                    format_args!(
                        "ticket={} epoch={} counters={} events={}",
                        self.submitted.ticket(),
                        self.submitted.epoch.0,
                        self.submitted.prefix.effects.counters.len(),
                        self.submitted.prefix.effects.events.len()
                    ),
                );
                for counters in std::mem::take(&mut self.submitted.prefix.effects.counters) {
                    counters.apply(&self.runtime, &completed.ok_or(Error::Argument)?)?;
                }
                // Release words follow all physical and canonical effects of this
                // prefix. Failed proof never exposes a ready-looking semaphore.
                for signal in &self.submitted.prefix.effects.events {
                    self.runtime.event_release(signal, self.submitted.epoch)?;
                }
                drop(trace);
                timing.advance("presentation");
                if let Some(presentation) = self.submitted.origin.presentation() {
                    presentation
                        .with_completion_wait(hardware_wait_ns)
                        .apply(&mut self.runtime)?;
                }
                Ok(true)
            }))
            .unwrap_or_else(|_| {
                Err(Error::Unsupported(
                    "GPU completion panicked; canonical/frontier publication withheld".into(),
                ))
            });
        let result = result.map_err(|error| self.runtime.pending_source_error(error));
        if let Err(error) = &result {
            self.runtime.fault_pending_writes(error.clone());
        }
        platform::frame_trace::event(
            "completion_result",
            format_args!(
                "ticket={} epoch={} result={result:?}",
                self.submitted.ticket(),
                self.submitted.epoch.0
            ),
        );
        CompletionResult {
            work: self,
            result,
            cpu_publications,
        }
    }
}

impl Runtime {
    pub fn fault_replay(&mut self) {
        self.fault_pending_writes(Error::Unsupported(
            "GPU replay stopped by its owner without a retained lower-level cause".into(),
        ));
    }

    pub(super) fn fault_replay_with(&mut self, error: &Error) {
        self.fault_pending_writes(error.clone());
    }

    pub fn completion_pending(&self) -> bool {
        self.asynchronous.completion_in_flight.is_some() || !self.asynchronous.submitted.is_empty()
    }

    pub fn take_completion_work(&mut self, wait: bool) -> Result<Option<CompletionWork>, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "completion-admission",
            "select-prefix",
        );
        if self.asynchronous.completion_in_flight.is_some() {
            return Ok(None);
        }
        let Some(submitted) = self.asynchronous.submitted.pop_front() else {
            return Ok(None);
        };
        self.asynchronous.completion_in_flight = Some(submitted.epoch);
        self.asynchronous.completion_present = submitted.is_present();
        timing.advance("device-session");
        let runtime = self.worker(crate::native::Phase::Completion(submitted.ticket()));
        timing.advance("completion-owner");
        Ok(Some(CompletionWork {
            runtime,
            submitted,
            wait,
        }))
    }

    pub fn commit_completion_work(&mut self, completion: CompletionResult) -> Result<bool, Error> {
        let CompletionResult {
            work,
            result,
            cpu_publications,
        } = completion;
        let submitted = work.submitted;
        if self.asynchronous.completion_in_flight != Some(submitted.epoch) {
            self.fault_replay_with(&Error::Argument);
            return Err(Error::Argument);
        }
        self.asynchronous.completion_in_flight = None;
        self.asynchronous.completion_present = false;
        match result {
            Ok(false) => {
                self.asynchronous.submitted.push_front(submitted);
                return Ok(false);
            }
            Err(error) => {
                self.asynchronous.submitted.push_front(submitted);
                self.fault_replay_with(&error);
                return Err(error);
            }
            Ok(true) => {}
        }
        // A sticky failure from recording must never be laundered by a later
        // successful physical wait. It retains all writer/frontier ownership.
        // Guarded CPU visibility keeps holes in the contiguous frontier.
        if let Origin::Cpu { publication, .. } = &submitted.origin {
            if let Err(error) = self.complete_cpu_publication(submitted.epoch, publication.clone())
            {
                self.asynchronous.submitted.push_front(submitted);
                self.fault_replay_with(&error);
                return Err(error);
            }
        } else if submitted.prefix.effects.canonical {
            if let Err(error) = self.complete_pending_writes_through(submitted.epoch) {
                self.asynchronous.submitted.push_front(submitted);
                self.fault_replay_with(&error);
                return Err(error);
            }
        }
        if cpu_publications {
            self.retire_cpu_publications(
                submitted.epoch,
                submitted.prefix.joined_visibility.as_ref(),
            )?;
        } else if let Err(error) = self.ensure_replay_healthy() {
            // The empty-publication path still observes a fault latched
            // after execution and before this commit.
            self.asynchronous.submitted.push_front(submitted);
            return Err(error);
        }
        if !submitted.prefix.effects.publications.is_empty() {
            self.reclamation_generation = self.reclamation_generation.wrapping_add(1);
        }
        self.asynchronous.submitted_bytes = self
            .asynchronous
            .submitted_bytes
            .saturating_sub(submitted.retained_bytes);
        match submitted.origin {
            Origin::Finished { job, .. } => {
                self.asynchronous.outstanding_presents -=
                    usize::from(matches!(job.kind, Kind::Present(_)));
                self.asynchronous.native_submitted.remove(&job.ticket);
                self.asynchronous.queued_bytes = self
                    .asynchronous
                    .queued_bytes
                    .checked_sub(job.enqueue_bytes)
                    .ok_or(Error::Argument)?;
                self.asynchronous.done.insert(job.ticket);
                while self
                    .asynchronous
                    .done
                    .remove(&(self.asynchronous.frontier + 1))
                {
                    self.asynchronous.frontier += 1;
                }
                self.asynchronous.complete_replay_through(submitted.epoch);
            }
            Origin::Cpu { access, .. } => {
                self.asynchronous.complete_visibility_epoch(submitted.epoch);
                self.asynchronous
                    .cpu_visibility_followup
                    .get_mut(&access)
                    .ok_or(Error::Argument)?
                    .published = true;
            }
            Origin::Partial { .. } if submitted.prefix.effects.canonical => {
                self.asynchronous.complete_replay_through(submitted.epoch);
            }
            Origin::Partial { .. } => {}
        }
        // Catalog reclamation needs the renderer. The replay worker performs
        // it at admission, never from this independent completion path.
        self.prune_writes()?;
        // The atomic word is stored by CompletionWork before this commit.
        // Attention follows the actual canonical frontier, never that store.
        self.committed_event_attention(&submitted.prefix.effects.events)?;
        Ok(true)
    }
}
