//! A bounded replay slice lends the renderer, never the frontend lock. All
//! definitions and canonical storage are lifetime-backed shared handles.
use super::*;
use crate::native::ReplayProgress;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayEpoch(pub(in crate::native) u64);

#[must_use = "execute and commit the owned renderer loan"]
pub struct ReplayWork {
    runtime: Runtime,
    queue: u64,
    epoch: ReplayEpoch,
    job: Job,
}

#[must_use = "return the renderer and retain submitted ownership"]
pub struct ReplayCompletion {
    work: ReplayWork,
    result: Result<ReplayProgress, Error>,
}

impl ReplayWork {
    /// No frontend/runtime mutex or guest-thread TLS is borrowed here.
    pub fn execute(mut self) -> ReplayCompletion {
        let executed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.runtime
                .adopt_packet(std::mem::take(&mut self.job.packet))?;
            self.runtime.begin_replay_counter_scope(self.queue)?;
            let progress = match &self.job.kind {
                Kind::Commands {
                    sequence, commands, ..
                } => self
                    .runtime
                    .execute_replay(self.queue, *sequence, commands, self.job.modes),
                Kind::Present(present) => self.runtime.perform_present(self.queue, present),
            }?;
            self.job.blocked = match progress {
                ReplayProgress::Blocked(epoch) => Some(epoch),
                _ => None,
            };
            self.runtime.submit_replay_prefix(&progress)?;
            Ok(progress)
        }));
        let result = match executed {
            Ok(result) => result,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string panic");
                Err(Error::Unsupported(format!(
                    "owned GPU replay panicked: {message}; completion/frontiers withheld"
                )))
            }
        };
        let packet = self.runtime.release_packet();
        let result = match packet {
            Ok(packet) => {
                self.job.packet = packet;
                result
            }
            Err(error) => result.and(Err(error)),
        };
        let result = result.map_err(|error| self.runtime.pending_source_error(error));
        if let Err(error) = &result {
            self.runtime.fault_pending_writes(error.clone());
        }
        // Any renderer unwound inside execute is dropped outside the producer
        // lock; GameRenderer owns device-idle teardown before imported pins.
        ReplayCompletion { work: self, result }
    }
}

impl Runtime {
    pub fn replay_in_flight(&self) -> bool {
        self.asynchronous.in_flight.is_some()
    }

    pub fn replay_epoch_done(&self, epoch: ReplayEpoch) -> bool {
        self.asynchronous.completed_replay_epoch >= epoch.0
    }

    pub fn needs_renderer_barrier(name: &str) -> bool {
        matches!(
            name,
            "nvnMemoryPoolInitialize"
                | "nvnMemoryPoolFinalize"
                | "nvnMemoryPoolMapVirtual"
                | "nvnMemoryPoolInvalidateMappedRange"
                | "nvnBufferInvalidateMappedRange"
                | "nvnQueueInitialize"
                | "nvnQueueFinalize"
                | "nvnQueueFinish"
                | "nvnDeviceFinalize"
                | "nvnWindowFinalize"
                | "nvnTextureInitialize"
                | "nvnTextureReadTexels"
                | "nvnTextureReadTexelsStrided"
                | "nvnTextureWriteTexels"
                | "nvnTextureWriteTexelsStrided"
                | "nvnTextureFlushTexels"
                | "nvnTextureInvalidateTexels"
        )
    }

    pub fn frontend_replay_barrier(
        &self,
        name: &str,
        cpu: &cpu::Cpu,
    ) -> Result<Option<ReplayEpoch>, Error> {
        if name == "nvnMemoryPoolInitialize"
            && self.native_gpu_guard_active()
            && matches!(self.pool_info(cpu.x[0]), Err(Error::Object(_)))
        {
            return Ok(None);
        }
        if name == "nvnTextureInitialize" {
            let pointer = cpu.x[1].checked_add(80).ok_or(Error::Argument)?;
            let packaged = u64::from_le_bytes(self.read(pointer, 8)?.try_into().unwrap());
            if packaged == 0 {
                return Ok(None);
            }
        }
        Ok((Self::needs_renderer_barrier(name)
            && self.asynchronous.next_replay_epoch > self.asynchronous.completed_replay_epoch)
            .then_some(ReplayEpoch(self.asynchronous.next_replay_epoch)))
    }

    pub fn take_replay_work(&mut self) -> Result<Option<ReplayWork>, Error> {
        if self.asynchronous.stopped {
            return Ok(None);
        }
        if self.replay_in_flight() {
            return Ok(None);
        }
        self.ensure_replay_healthy()?;
        // A reserved CPU consumer gets the next legal renderer boundary once
        // its overlapping immutable publications have committed. Unrelated
        // queue heads must not continually overtake that real consumer.
        if self.cpu_visibility_waiting_for_renderer()? {
            return Ok(None);
        }
        // Resource backpressure, not an operation-completion policy. Several
        // independent prefixes remain in flight while completion frees staging.
        if self.asynchronous.submitted.len()
            + usize::from(self.asynchronous.completion_in_flight.is_some())
            >= 32
            || self.asynchronous.submitted_bytes >= 64 * 1024 * 1024
        {
            return Ok(None);
        }
        self.retire_texture_candidates()?;
        let mut heads: Vec<_> = self
            .asynchronous
            .queues
            .iter()
            .filter_map(|(&queue, jobs)| jobs.front().map(|job| (job.ticket, queue)))
            .collect();
        heads.sort_unstable();
        for (_, queue) in heads {
            let job = self.asynchronous.queues[&queue]
                .front()
                .ok_or(Error::Argument)?;
            if !self.job_ready(job)? {
                continue;
            }
            let renderer = self
                .renderer
                .as_ref()
                .ok_or_else(|| Error::Unsupported("GPU replay is not initialized".into()))?;
            if !renderer.submission_ready(self, queue)? {
                continue;
            }
            let epoch = ReplayEpoch(
                self.asynchronous
                    .next_replay_epoch
                    .checked_add(1)
                    .ok_or(Error::Argument)?,
            );
            let mut intervals = Vec::new();
            // Event/query/present CPU destinations are known before replay.
            // Buffer/image GPU writers publish their resolved destinations at
            // actual use, before recording/submitting, not whole pool bounds.
            match &job.kind {
                Kind::Commands { commands, .. } => {
                    for command in commands.cpu_writes() {
                        match command {
                            Body::SignalEvent(signal) => {
                                let address = signal.storage.value();
                                intervals.push((
                                    address,
                                    address.checked_add(4).ok_or(Error::Argument)?,
                                ));
                            }
                            Body::ReportCounter(counter) => {
                                let address = counter.address.value();
                                for span in self.gpu_spans(address, 16)? {
                                    if let Some(base) = span.cpu_address {
                                        intervals.push((
                                            base,
                                            base.checked_add(span.size).ok_or(Error::Argument)?,
                                        ));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Kind::Present(present) => {
                    let address = present.window.checked_add(80).ok_or(Error::Argument)?;
                    intervals.push((address, address.checked_add(8).ok_or(Error::Argument)?));
                }
            }
            if !self.begin_pending_writes(epoch, &intervals)? {
                continue;
            }
            // This facade has no frontend command/recording/object collections.
            // Cloning these handles never clones catalogs or game payloads.
            let mut runtime = self.replay_facade();
            runtime.replay_recording = true;
            runtime.present_hooks = self.present_hooks;
            runtime.window_extent = self.window_extent;
            runtime.counter_clock = self.counter_clock;
            runtime.replay_ns = self.replay_ns;
            runtime.frame_dump = self.frame_dump.take();
            runtime.renderer = self.renderer.take();
            let job = self
                .asynchronous
                .queues
                .get_mut(&queue)
                .unwrap()
                .pop_front()
                .unwrap();
            self.observe_gpu_wait_admission(&job);
            self.asynchronous.next_replay_epoch = epoch.0;
            self.asynchronous.in_flight = Some(epoch);
            self.asynchronous.in_flight_present = matches!(job.kind, Kind::Present(_));
            self.asynchronous.recording_packet_epoch = Some(job.packet.epoch());
            return Ok(Some(ReplayWork {
                runtime,
                queue,
                epoch,
                job,
            }));
        }
        Ok(None)
    }

    pub fn commit_replay_work(&mut self, completion: ReplayCompletion) -> Result<bool, Error> {
        let ReplayCompletion { work, result } = completion;
        let ReplayWork {
            mut runtime,
            queue,
            epoch,
            job,
        } = work;
        if self.asynchronous.in_flight != Some(epoch) {
            self.fault_pending_writes(Error::Argument);
            return Err(Error::Argument);
        }
        self.renderer = runtime.renderer.take();
        self.frame_dump = runtime.frame_dump.take();
        self.replay_ns = runtime.replay_ns;
        self.asynchronous.in_flight = None;
        self.asynchronous.in_flight_present = false;
        self.asynchronous.recording_packet_epoch = None;
        let progress = match result {
            Ok(progress) => progress,
            Err(error) => {
                self.asynchronous
                    .queues
                    .entry(queue)
                    .or_default()
                    .push_front(job);
                self.fault_replay_with(&error);
                return Err(
                    error.context(format!("owned replay queue {queue:#x}, epoch {}", epoch.0))
                );
            }
        };
        if let Err(error) = self.finish_recording_writes(epoch) {
            self.asynchronous
                .queues
                .entry(queue)
                .or_default()
                .push_front(job);
            self.fault_replay_with(&error);
            return Err(error);
        }
        let renderer = self.renderer.as_mut().ok_or(Error::Argument)?;
        let (token, waiter, writes, images, faults, counters, events, canonical) =
            renderer.submitted_replay();
        if counters
            .as_ref()
            .is_some_and(|c| c.queries.scope() != queue)
        {
            self.fault_replay_with(&Error::Argument);
            return Err(Error::Argument);
        }
        let retained_bytes = images
            .iter()
            .map(|image| image.retained_bytes())
            .chain(writes.iter().map(|buffer| buffer.retained_bytes()))
            .chain(faults.iter().map(|fault| fault.retained_bytes()))
            .fold(0, u64::saturating_add);
        self.asynchronous.submitted_bytes = self
            .asynchronous
            .submitted_bytes
            .saturating_add(retained_bytes);
        let complete = matches!(progress, ReplayProgress::Complete);
        if complete {
            // execute() has already flushed the ENTIRE job successfully.
            // This fact permits native queue ordering, not a ready guest fence.
            self.asynchronous.native_submitted.insert(job.ticket);
        }
        let present = complete && matches!(job.kind, Kind::Present(_));
        let yielded = matches!(progress, ReplayProgress::Yielded);
        let present_window = if runtime.asynchronous.present_result.is_some() {
            match &job.kind {
                Kind::Present(present) => Some(present.window),
                _ => return Err(Error::Argument),
            }
        } else {
            None
        };
        self.record_submitted_cpu_publications(
            epoch,
            &writes,
            &images,
            counters.as_ref(),
            &events,
            present_window,
        )?;
        self.observe_submitted_events(queue, &job, epoch, token, &events);
        let source_ticket = job.ticket;
        let job = if complete {
            Some(job)
        } else {
            self.asynchronous
                .queues
                .entry(queue)
                .or_default()
                .push_front(job);
            None
        };
        self.asynchronous
            .submitted
            .push_back(super::completion::SubmittedReplay {
                epoch,
                source_ticket,
                job,
                present,
                token,
                waiter,
                writes,
                images,
                faults,
                counters,
                events,
                presentation: runtime.asynchronous.present_result.take(),
                retained_bytes,
                canonical,
            });
        Ok(complete || yielded)
    }
}
