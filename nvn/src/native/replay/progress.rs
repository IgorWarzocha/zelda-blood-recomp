//! Suspend at the unsatisfied event, never replaying already recorded work.
use super::{Body, Error, Executor, Runtime, events::EventStep};
use crate::record::WaitEvent;
mod lookahead;
mod profile;
mod registers;

#[derive(Debug)]
pub enum ReplayProgress {
    /// All logical commands recorded; the owned loan still flushes their
    /// actual submission before returning. Not physical/canonical completion.
    Complete,
    Waiting(WaitEvent),
    Yielded(&'static str),
    Blocked(crate::native::ReplayEpoch, &'static str),
}

impl ReplayProgress {
    pub(super) fn suspension_reason(&self) -> Option<&'static str> {
        match self {
            Self::Complete => None,
            Self::Waiting(_) => Some("event-wait"),
            Self::Yielded(reason) | Self::Blocked(_, reason) => Some(*reason),
        }
    }
}

pub(super) struct Pending {
    sequence: u64,
    commands: crate::recording::Commands,
    cursor: usize,
    reported_wait: bool,
    blocked: Option<crate::native::ReplayEpoch>,
    compilation: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    lookahead: Option<lookahead::Window>,
}

impl Runtime {
    pub(in crate::native) fn execute_replay(
        &mut self,
        queue: u64,
        sequence: u64,
        commands: &crate::recording::Commands,
        modes: (bool, bool),
    ) -> Result<ReplayProgress, Error> {
        let (origin, depth) = modes;
        let mut executor = self
            .renderer
            .take()
            .ok_or_else(|| Error::Unsupported("GPU replay is not initialized".into()))?;
        executor.begin_source_observation(self);
        executor.window_origin_upper = origin;
        executor.depth_minus_w = depth;
        let started = std::time::Instant::now();
        let _timing = super::phase_profile::Span::begin("replay-job", "resume-submission");
        let result = executor.resume_submission(self, queue, sequence, commands);
        self.replay_ns = self
            .replay_ns
            .saturating_add(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        if result.is_err() {
            executor.abort_texture_commands();
            executor.faulted = true;
        }
        self.renderer = Some(executor);
        result
    }

    pub(in crate::native) fn commit_recording_progress(&mut self, sequence: u64) {
        self.replayed_submissions.insert(sequence);
        while self
            .replayed_submissions
            .remove(&(self.replay_frontier + 1))
        {
            self.replay_frontier += 1;
        }
        self.recordings.note_replayed(self.replay_frontier);
    }
}

impl Executor {
    pub(in crate::native) fn submission_cursor(
        &self,
        queue: u64,
        sequence: u64,
    ) -> Result<usize, Error> {
        match self.pending.get(&queue) {
            Some(pending) if pending.sequence == sequence => Ok(pending.cursor),
            Some(_) => Err(Error::Unsupported(
                "submission overtakes a waiting queue".into(),
            )),
            None => Ok(0),
        }
    }

    pub(in crate::native) fn submission_ready(
        &self,
        runtime: &Runtime,
        queue: u64,
    ) -> Result<bool, Error> {
        if !self
            .bridge_scratch
            .ready(queue, self.gpu.completion_waiter())?
        {
            return Ok(false);
        }
        let Some(pending) = self.pending.get(&queue) else {
            return Ok(true);
        };
        if pending
            .compilation
            .as_ref()
            .is_some_and(|ready| !ready.load(std::sync::atomic::Ordering::Acquire))
            && !self
                .native_pipelines
                .required_memory_pressure(runtime.reclamation_generation())
            && !self
                .native_cold_compiler
                .required_memory_pressure(runtime.reclamation_generation())
            && !self.native_pipelines.anticipated_progress_ready()
            && !pending.lookahead.as_ref().is_some_and(|window| {
                window.needs_attention(pending.cursor, pending.commands.len())
            })
        {
            return Ok(false);
        }
        if let Some(Body::WaitEvent(wait)) = pending.commands.get(pending.cursor) {
            runtime.observe_pending_event(
                queue,
                pending.cursor,
                &pending.commands,
                *wait,
                self.queues
                    .get(&queue)
                    .and_then(|state| state.release_epoch),
            );
        }
        if let Some(epoch) = pending.blocked {
            if !runtime.canonical_epoch_done(epoch)? {
                return Ok(false);
            }
        }
        match pending.commands.get(pending.cursor) {
            Some(Body::WaitEvent(wait)) => {
                if let Some(epoch) = self
                    .queues
                    .get(&queue)
                    .and_then(|state| state.release_epoch)
                {
                    if !runtime.canonical_epoch_done(epoch)? {
                        return Ok(false);
                    }
                }
                runtime.event_wait_ready(wait)
            }
            _ => Ok(true),
        }
    }
    fn resume_submission(
        &mut self,
        runtime: &Runtime,
        queue: u64,
        sequence: u64,
        commands: &crate::recording::Commands,
    ) -> Result<ReplayProgress, Error> {
        if self.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut pending = match self.pending.remove(&queue) {
            Some(pending) if pending.sequence == sequence => pending,
            Some(pending) => {
                self.pending.insert(queue, pending);
                return Err(Error::Unsupported(
                    "submission overtakes a waiting queue".into(),
                ));
            }
            None => Pending {
                sequence,
                commands: commands.clone(),
                cursor: 0,
                reported_wait: false,
                blocked: None,
                compilation: None,
                lookahead: None,
            },
        };
        let mut state = self.queues.remove(&queue).unwrap_or_default();
        state.swap(self);
        pending.blocked = None;
        let mut committed_error = false;
        let result = (|| {
            self.poll_image_consumers(runtime)?;
            self.retire_pools(runtime)?;
            if pending.compilation.is_some() {
                // Service immutable future work independently of the parked
                // consumer. No guest cursor, resource or completion advances.
                self.anticipate_submission(
                    runtime,
                    &pending.commands,
                    pending.cursor,
                    &mut pending.lookahead,
                );
                let generation = runtime.reclamation_generation();
                let driver_required = self
                    .native_pipelines
                    .take_required_memory_pressure(generation);
                let cpu_required = self
                    .native_cold_compiler
                    .take_required_memory_pressure(generation);
                if let Some(required) = driver_required.into_iter().chain(cpu_required).max() {
                    self.reclaim_required_pipeline_headroom(runtime, required)?;
                    platform::memory::CompilationPermit::wake_waiters();
                }
                if pending
                    .compilation
                    .as_ref()
                    .is_some_and(|ready| !ready.load(std::sync::atomic::Ordering::Acquire))
                {
                    return Ok(ReplayProgress::Yielded("compilation-still-pending"));
                }
                pending.compilation = None;
            }
            let first = pending.cursor;
            while pending.cursor < pending.commands.len() {
                self.profile_progress(runtime, queue, &pending);
                runtime.ensure_replay_healthy()?;
                let budget = super::workload::COMMAND_LIMIT - (pending.cursor - first);
                if self.replay_register_run(queue, &mut pending, budget) {
                    // Register programs are bounded to 64 original commands.
                    // Keep the actual command budget and useful-work clock;
                    // every GPU operation/event remains its own replay boundary.
                    if self.finish_queued_input_operation() {
                        return Ok(ReplayProgress::Yielded("queued-input-tail"));
                    }
                    if let Some(reason) =
                        self.recording_slice_reason(runtime, pending.cursor - first)
                    {
                        return Ok(ReplayProgress::Yielded(reason));
                    }
                    continue;
                }
                let command = pending
                    .commands
                    .get(pending.cursor)
                    .ok_or(Error::Argument)?;
                // The command name attributes all boundary preparation as well
                // as execution; nested draw/stage spans remain non-additive.
                let _command_timing =
                    super::phase_profile::Span::begin("replay-command", command.op().name());
                if Self::bridge_scratch_consumer(command) && !self.admit_bridge_scratch(queue)? {
                    return Ok(ReplayProgress::Yielded("bridge-scratch-retirement"));
                }
                self.command_cursor = Some((queue, sequence, pending.cursor));
                // Harvest this continuation's fault-checked observations
                // BEFORE any stage replays its resource/input preparation.
                // Idempotent body copies must not erase an unharvested read.
                self.poll_native_pointer_reads(runtime)?;
                self.producer_command = Some(crate::native::provenance::Command {
                    queue,
                    submission: sequence,
                    cursor: pending.cursor,
                    operation: command.op().name(),
                    parameters: match command {
                        Body::CopyB2B(c) => Some((
                            "source,destination,size",
                            [c.src.value(), c.dst.value(), c.size, 0],
                        )),
                        Body::ClearBuf(c) => Some((
                            "destination,size,value",
                            [c.address.value(), c.size, u64::from(c.value), 0],
                        )),
                        Body::UpdateUb(c) => Some((
                            "destination,byte_count",
                            [c.dst.value(), c.data.len() as u64, 0, 0],
                        )),
                        Body::Dispatch(c) => Some((
                            "groups_x,groups_y,groups_z,caller",
                            [
                                c.x as u32 as u64,
                                c.y as u32 as u64,
                                c.z as u32 as u64,
                                c.caller.value(),
                            ],
                        )),
                        Body::DispatchInd(c) => Some((
                            "indirect,caller",
                            [c.indirect.value(), c.caller.value(), 0, 0],
                        )),
                        Body::CopyB2T(c) => Some((
                            "source,texture,flags",
                            [
                                c.source.value(),
                                c.texture.value(),
                                c.flags as u32 as u64,
                                0,
                            ],
                        )),
                        Body::CopyT2B(c) => Some((
                            "texture,destination,flags",
                            [
                                c.texture.value(),
                                c.destination.value(),
                                c.flags as u32 as u64,
                                0,
                            ],
                        )),
                        Body::CopyT2T(c) => Some((
                            "source_texture,destination_texture,flags",
                            [c.src.value(), c.dst.value(), c.flags as u32 as u64, 0],
                        )),
                        Body::ClearTex(c) => Some(("texture", [c.texture.value(), 0, 0, 0])),
                        _ => None,
                    },
                });
                self.producer_compute_key = None;
                self.resume_image_consumer(runtime)?;
                self.producer_native_sources.clear();
                self.producer_native_pipeline = None;
                let release = matches!(command, Body::SignalEvent(_));
                if matches!(command, Body::WaitEvent(_)) {
                    if let Some(epoch) = self.release_epoch {
                        if !runtime.canonical_epoch_done(epoch)? {
                            return Err(Error::blocked_on_replay(epoch));
                        }
                    }
                }
                self.counter_command_boundary(runtime, command)?;
                let context = |error: Error| {
                    error.context(format!(
                        "queue {queue:#x}, submit {sequence}, command {} ({})",
                        pending.cursor,
                        command.op().name()
                    ))
                };
                self.draw_bakes.command(
                    super::draw_tape::DrawTape::direct(command),
                    matches!(command, Body::BindProgram(_) | Body::SetRt(_)),
                );
                let mut consumed = 1;
                let mut post_issue_error = None;
                match self.replay_event(runtime, command).map_err(context)? {
                    EventStep::Wait(wait) => {
                        if !pending.reported_wait {
                            pending.reported_wait = true;
                            eprintln!(
                                "nvn: async queue {queue:#x}, submit {sequence} suspended at command {}, event {:#x}, mode {:?}, target {}, current {} (asynchronous CPU submission)",
                                pending.cursor,
                                wait.storage.value(),
                                wait.mode,
                                wait.value,
                                runtime
                                    .canonical_event_snapshot(wait.storage.value())?
                                    .value
                            );
                        }
                        return Ok(ReplayProgress::Waiting(wait));
                    }
                    EventStep::Done => {}
                    EventStep::NotEvent => {
                        self.open_admission_window(
                            runtime,
                            &pending.commands,
                            pending.cursor,
                            budget,
                            command,
                        );
                        if super::draw_tape::DrawTape::direct(command)
                            && self.can_plan_draw_pair(runtime, budget)
                            && let Some(next) = pending.commands.get(pending.cursor + 1)
                        {
                            self.draw_stream.preview(
                                crate::native::provenance::Command {
                                    queue,
                                    submission: sequence,
                                    cursor: pending.cursor + 1,
                                    operation: next.op().name(),
                                    parameters: None,
                                },
                                next,
                            );
                        }
                        let result = self.command(runtime, command).map_err(context);
                        let extra = self.draw_stream.finish();
                        if extra == 0 {
                            result?;
                        } else {
                            consumed += extra;
                            post_issue_error = result.err();
                        }
                        self.note_guest_command(command);
                        for _ in 0..extra {
                            self.note_guest_launch();
                        }
                    }
                }
                for cursor in pending.cursor..pending.cursor + consumed {
                    self.native_pointer_reads.finish((queue, sequence, cursor));
                    self.finish_texture_command((queue, sequence, cursor));
                }
                pending.cursor += consumed;
                if let Some(error) = post_issue_error {
                    committed_error = true;
                    return Err(error);
                }
                if release {
                    self.release_epoch = Some(runtime.active_replay_epoch()?);
                }
                if let Some(epoch) = self.canonical_pause.take() {
                    pending.blocked = Some(epoch);
                    return Ok(ReplayProgress::Blocked(epoch, "post-operation-publication"));
                }
                if self.finish_queued_input_operation() {
                    return Ok(ReplayProgress::Yielded("queued-input-tail"));
                }
                if release {
                    return Ok(ReplayProgress::Yielded("event-release"));
                }
                if let Some(reason) = self.recording_slice_reason(runtime, pending.cursor - first) {
                    return Ok(ReplayProgress::Yielded(reason));
                }
            }
            Ok(ReplayProgress::Complete)
        })();
        self.admission_windows.cut();
        self.draw_bakes.command(false, false);
        self.draw_stream.finish();
        let mut dependency_source = None;
        let result = match result {
            Err(error) if !committed_error && error.native_compilation_pending().is_some() => {
                pending.compilation = error.native_compilation_pending().cloned();
                self.anticipate_submission(
                    runtime,
                    &pending.commands,
                    pending.cursor,
                    &mut pending.lookahead,
                );
                eprintln!(
                    "nvn: native compilation suspended queue={queue:#x} submit={sequence} command={} operation={:?}; consuming operation not issued, seal real prefix and return renderer for CPU visibility",
                    pending.cursor,
                    pending
                        .commands
                        .get(pending.cursor)
                        .map(|command| command.op().name()),
                );
                Ok(ReplayProgress::Yielded("compilation-pending"))
            }
            Err(error) if !committed_error && error.replay_dependency().is_some() => {
                let (epoch, site) = error.replay_dependency_site().unwrap();
                if let Some(reason) = self.recording_budget_yield.take() {
                    Ok(ReplayProgress::Yielded(reason))
                } else {
                    pending.blocked = Some(epoch);
                    dependency_source = Some(site);
                    Ok(ReplayProgress::Blocked(epoch, "canonical-dependency"))
                }
            }
            other => other,
        };
        platform::frame_trace::event(
            "replay_cursor",
            format_args!(
                "queue={queue} submission={sequence} cursor={} commands={} next_op={:?} progress={result:?} recorded={:?} dependency_source={dependency_source:?}",
                pending.cursor,
                pending.commands.len(),
                pending
                    .commands
                    .get(pending.cursor)
                    .map(|command| command.op().name()),
                self.gpu.recorded(),
            ),
        );
        self.command_cursor = None;
        state.swap(self);
        self.queues.insert(queue, state);
        if !matches!(result, Ok(ReplayProgress::Complete)) {
            self.pending.insert(queue, pending);
        }
        result
    }
}
