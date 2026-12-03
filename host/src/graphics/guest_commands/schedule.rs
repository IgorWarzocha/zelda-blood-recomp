//! A queue's accepted logical work may outlive the submitting CPU call.
//! Keep the cursor over sealed Vulkan programs and sparse ordering points.
use super::{
    BootFault, Point, State, fault,
    list::Commands,
    queue::{IssueSpan, Queue},
    sync::{Issue, SyncAction},
};
use crate::graphics::{
    guest_memory::{OrderedPredicate, Resources},
    native_scene::{self, Materialize},
};
use crate::map::SharedSpace;
use std::sync::Arc;
mod event_demands {
    //! An original blocked consumer can nominate a submit cut, never satisfy a wait.
    use super::super::events::matches_wait;
    use crate::graphics::guest_memory::EventWord;
    use platform::fast_hash::FastHashSet;
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub(in crate::graphics::guest_commands) struct EventDemands {
        blocked: BTreeMap<u32, Wait>,
        device_signaled: FastHashSet<u64>,
    }

    struct Wait {
        address: u64,
        physical: u64,
        backing: u64,
        expected: u32,
        wrap: bool,
    }

    impl EventDemands {
        pub fn record_device_signal(&mut self, physical: u64) {
            self.device_signaled.insert(physical);
        }

        pub fn is_device_signaled(&self, physical: u64) -> bool {
            self.device_signaled.contains(&physical)
        }

        pub fn blocked(&mut self, queue: u32, word: &EventWord, expected: u32, wrap: bool) {
            // pump retires the previous condition before advancing this exact
            // queue incarnation. Keep only its current blocked word and comparison.
            self.blocked.insert(
                queue,
                Wait {
                    address: word.address(),
                    physical: word.physical_address(),
                    backing: word.backing_serial(),
                    expected,
                    wrap,
                },
            );
        }

        pub fn clear(&mut self, queue: u32) {
            if !self.blocked.is_empty() {
                self.blocked.remove(&queue);
            }
        }

        /// None means an ADD result is unknown, not that its wait is satisfied.
        /// Publish a potentially releasing producer rather than hold it behind a
        /// suffix. Only the consumer's live observation can decide the wait.
        pub fn needs_signal(&self, producer: u32, word: &EventWord, result: Option<u32>) -> bool {
            self.blocked.iter().any(|(&queue, demand)| {
                queue != producer
                    && demand.address == word.address()
                    && demand.physical == word.physical_address()
                    && demand.backing == word.backing_serial()
                    && result.is_none_or(|value| matches_wait(value, demand.expected, demand.wrap))
            })
        }
    }
}
pub(super) use event_demands::EventDemands;
mod events;
pub(super) use events::DelayedWait;
mod issue;
pub(super) use issue::{Ready, flush};
use issue::{flush_device, ready_prefix};
mod pump {
    //! Requalify queues and coalesce them into one device-level DeviceBatch under SDK ownership.
    use super::super::GuestDevice;
    use super::super::queue::SelectedQueue;
    use super::*;

    pub(in crate::graphics::guest_commands) struct BatchSweep {
        pub runnable: bool,
        pub guest_word: bool,
        pub host_point_pending: bool,
        pub physical: Option<nvn::HostObservation>,
        pub publish: Option<(u64, SelectedQueue, u64)>,
    }

    pub(in crate::graphics::guest_commands) fn pump_batch(
        guest: &mut GuestDevice,
        space: &SharedSpace,
        progress: &crate::graphics::Progress,
        has_waiters: impl Fn() -> bool,
    ) -> Result<BatchSweep, BootFault> {
        let _fault_cut = guest.resources.native_fault_cut_window();
        guest.commands.drain_present_inbox()?;
        let State {
            queues,
            pending,
            batch,
            wake,
            render_demand,
            recording_pool,
            event_demands,
            ..
        } = &mut guest.commands;
        batch.ensure_workers(recording_pool.as_ref());
        batch.apply_pending_tails(queues);

        let mut last_blocks: std::collections::BTreeMap<u64, (SelectedQueue, Block)> =
            std::collections::BTreeMap::new();
        let mut runnable = false;
        let mut yielded_for_waiter = false;

        if batch.flush_requested {
            batch.flush_requested = false;
            let mut gpu = Gpu {
                demand: render_demand,
                device: &mut guest.device,
                renderer: &mut guest.renderer,
                window: &mut guest.window,
                resources: &mut guest.resources,
                scene: &mut guest.scene,
                space,
                progress,
                wake,
                event_demands,
                accepted_submission: false,
                woke_event_consumer: false,
                woke_sync_consumer: false,
            };
            flush_device(queues, &mut gpu, batch, "pool-retirement")?;
        }

        let mut addresses = Vec::new();
        for round in 0..64usize {
            addresses.clear();
            addresses.extend(pending.iter().copied());
            if addresses.is_empty() {
                break;
            }
            let mut round_progress = false;
            for &address in &addresses {
                if !pending.contains(&address) {
                    continue;
                }
                let queue = queues
                    .get_mut(&address)
                    .ok_or_else(|| fault(("invalid NVN queue", address)))?;
                event_demands.clear(queue.identity);
                let programs_before = batch.programs.len();
                let ends_before = batch.ends.len();
                let work_before = queue.work.len();
                let mut gpu = Gpu {
                    demand: render_demand,
                    device: &mut guest.device,
                    renderer: &mut guest.renderer,
                    window: &mut guest.window,
                    resources: &mut guest.resources,
                    scene: &mut guest.scene,
                    space,
                    progress,
                    wake,
                    event_demands,
                    accepted_submission: false,
                    woke_event_consumer: false,
                    woke_sync_consumer: false,
                };
                let advance = gpu.advance_with(queue, batch)?;
                let accepted = gpu.accepted_submission;
                let woke_consumer = gpu.woke_event_consumer || gpu.woke_sync_consumer;
                let selected = queue.selection();
                let work_after = queue.work.len();
                batch.apply_pending_tails(queues);

                trace_advance(address, &advance);
                let progressed = matches!(advance, Advance::Complete | Advance::Runnable)
                    || accepted
                    || woke_consumer
                    || batch.programs.len() != programs_before
                    || batch.ends.len() != ends_before
                    || work_after != work_before;
                match advance {
                    Advance::Complete => {
                        pending.remove(&address);
                        last_blocks.remove(&address);
                        round_progress = true;
                    }
                    Advance::Runnable => {
                        last_blocks.remove(&address);
                        round_progress = true;
                    }
                    Advance::Blocked(block) => {
                        last_blocks.insert(address, (selected, block));
                        if progressed {
                            round_progress = true;
                        }
                    }
                }
                // Yield owners.gpu cleanly right after a completed flush if an
                // SDK thread or nvn-prepare is waiting on the mutex.
                if accepted && batch.is_empty() && has_waiters() {
                    runnable = true;
                    yielded_for_waiter = true;
                    break;
                }
            }
            if yielded_for_waiter {
                break;
            }
            if !batch.is_empty()
                && (batch.programs.len() >= 64
                    || (batch.programs.len() >= 8 && batch.gpu_idle(None)?))
            {
                let cause = if batch.programs.len() >= 64 {
                    "prefix-watermark"
                } else {
                    "gpu-idle-kick"
                };
                let mut gpu = Gpu {
                    demand: render_demand,
                    device: &mut guest.device,
                    renderer: &mut guest.renderer,
                    window: &mut guest.window,
                    resources: &mut guest.resources,
                    scene: &mut guest.scene,
                    space,
                    progress,
                    wake,
                    event_demands,
                    accepted_submission: false,
                    woke_event_consumer: false,
                    woke_sync_consumer: false,
                };
                flush_device(queues, &mut gpu, batch, cause)?;
                if batch.is_empty() && has_waiters() {
                    runnable = true;
                    break;
                }
            }
            if !round_progress {
                break;
            }
            if round >= 16 && batch.is_empty() && has_waiters() {
                runnable = true;
                break;
            }
        }

        // Before releasing owners.gpu, close any prepared prefix (its AliasPrefix
        // owns replicas and CpuWriteObservation) and flush any batch that could
        // starve a parked observer, CPU waiter, or idle GPU.
        if !batch.is_empty() {
            let needs_scene_flush = batch.has_scene_op
                && guest
                    .scene
                    .as_ref()
                    .is_none_or(native_scene::State::needs_origin_flush);
            let publish_or_pending_blocked = last_blocks.values().any(|(_, block)| {
                matches!(block, Block::Publish(_) | Block::Physical(_, "event-value"))
            });
            let event_or_sync_blocked = last_blocks.values().any(|(_, block)| {
                matches!(
                    block,
                    Block::DeviceEvent(_)
                        | Block::GuestWord(_)
                        | Block::Issue("queue-sync" | "embedded-sync", _)
                )
            });
            let may_unblock_consumer = publish_or_pending_blocked
                || (event_or_sync_blocked && (batch.has_event_signal || batch.has_observed_end));
            let flush_cause = if !batch.preparation.is_empty() {
                Some("batch-prepared")
            } else if batch.flush_requested {
                Some("pool-retirement")
            } else if pending.is_empty() {
                Some("queue-idle")
            } else if needs_scene_flush {
                Some("scene-origin")
            } else if batch.has_event_signal {
                Some("event-signal")
            } else if batch.has_observed_end {
                Some("reservation-observer")
            } else if publish_or_pending_blocked {
                Some("batch-observer")
            } else if batch.programs.len() >= 96 {
                Some("prefix-watermark")
            } else if batch.gpu_feed_expired(None)? {
                Some("prefix-gpu-idle")
            } else {
                None
            };
            if let Some(cause) = flush_cause {
                let mut gpu = Gpu {
                    demand: render_demand,
                    device: &mut guest.device,
                    renderer: &mut guest.renderer,
                    window: &mut guest.window,
                    resources: &mut guest.resources,
                    scene: &mut guest.scene,
                    space,
                    progress,
                    wake,
                    event_demands,
                    accepted_submission: false,
                    woke_event_consumer: false,
                    woke_sync_consumer: false,
                };
                if flush_device(queues, &mut gpu, batch, cause)? && may_unblock_consumer {
                    // Flushing committed event signals, fence ends, or raw
                    // writes; requalify blocked consumers immediately.
                    runnable = true;
                }
            }
        }
        if batch.is_empty() {
            let gpu = Gpu {
                demand: render_demand,
                device: &mut guest.device,
                renderer: &mut guest.renderer,
                window: &mut guest.window,
                resources: &mut guest.resources,
                scene: &mut guest.scene,
                space,
                progress,
                wake,
                event_demands,
                accepted_submission: false,
                woke_event_consumer: false,
                woke_sync_consumer: false,
            };
            batch.retire_owners(&gpu);
        }
        debug_assert!(batch.preparation.is_empty());

        let mut physical: Option<nvn::HostObservation> = None;
        let mut host_point_pending = false;
        let mut guest_word = false;
        let mut publish = None;
        for (address, (selected, block)) in last_blocks {
            match block {
                Block::Publish(word) => {
                    publish.get_or_insert((address, selected, word));
                }
                Block::Physical(receipt, _) => {
                    nominate(&mut physical, receipt.into());
                }
                Block::Observation(receipt, _) => {
                    host_point_pending |= receipt.producer_position().is_some();
                    nominate(&mut physical, receipt);
                }
                Block::GuestWord(_) => guest_word = true,
                Block::DeviceEvent(_) | Block::Issue(_, _) => {}
            }
        }
        Ok(BatchSweep {
            runnable,
            guest_word,
            host_point_pending,
            physical,
            publish,
        })
    }

    fn nominate(current: &mut Option<nvn::HostObservation>, receipt: nvn::HostObservation) {
        if current
            .as_ref()
            .is_none_or(|prior| receipt.same_timeline(prior) && receipt.precedes(prior))
        {
            *current = Some(receipt);
        }
    }

    fn trace_advance(queue: u64, advance: &Advance) {
        let (kind, dependency, origin) = match advance {
            Advance::Complete => return,
            Advance::Runnable => ("runnable", 0, "none"),
            Advance::Blocked(block) => match block {
                Block::Issue(kind, dependency) => (*kind, *dependency, "issue"),
                Block::GuestWord(word) => ("guest-word", *word, "guest-word"),
                Block::DeviceEvent(word) => ("device-event", *word, "device-event"),
                Block::Physical(receipt, origin) => ("physical", receipt.value(), *origin),
                Block::Observation(receipt, origin) => ("physical", receipt.value(), *origin),
                Block::Publish(word) => ("cpu-publication", *word, "cpu-publication"),
            },
        };
        platform::frame_trace::event(
            "nvn_prefix_block",
            format_args!(
                "queue={queue} kind={kind} dependency={dependency} origin={origin} source=issue-worker"
            ),
        );
    }

    pub(in crate::graphics::guest_commands) fn pump_one(
        guest: &mut GuestDevice,
        space: &SharedSpace,
        progress: &crate::graphics::Progress,
        address: u64,
    ) -> Result<Advance, BootFault> {
        let _fault_cut = guest.resources.native_fault_cut_window();
        guest.commands.drain_present_inbox()?;
        let State {
            queues,
            pending,
            batch,
            wake,
            render_demand,
            recording_pool,
            event_demands,
            ..
        } = &mut guest.commands;
        batch.ensure_workers(recording_pool.as_ref());
        batch.apply_pending_tails(queues);
        let queue = queues
            .get_mut(&address)
            .ok_or_else(|| fault(("invalid NVN queue", address)))?;
        event_demands.clear(queue.identity);
        let mut gpu = Gpu {
            demand: render_demand,
            device: &mut guest.device,
            renderer: &mut guest.renderer,
            window: &mut guest.window,
            resources: &mut guest.resources,
            scene: &mut guest.scene,
            space,
            progress,
            wake,
            event_demands,
            accepted_submission: false,
            woke_event_consumer: false,
            woke_sync_consumer: false,
        };
        let advance = gpu.advance_with(queue, batch)?;
        batch.apply_pending_tails(queues);
        if matches!(&advance, Advance::Complete) {
            pending.remove(&address);
        }
        // Close any prepared prefix before returning across SDK lock release.
        if !batch.preparation.is_empty() || (pending.is_empty() && !batch.is_empty()) {
            let cause = if !batch.preparation.is_empty() {
                "batch-prepared"
            } else {
                "queue-idle"
            };
            let mut gpu = Gpu {
                demand: render_demand,
                device: &mut guest.device,
                renderer: &mut guest.renderer,
                window: &mut guest.window,
                resources: &mut guest.resources,
                scene: &mut guest.scene,
                space,
                progress,
                wake,
                event_demands,
                accepted_submission: false,
                woke_event_consumer: false,
                woke_sync_consumer: false,
            };
            flush_device(queues, &mut gpu, batch, cause)?;
        }
        debug_assert!(batch.preparation.is_empty());
        Ok(advance)
    }

    pub(in crate::graphics::guest_commands) fn flush_queue(
        guest: &mut GuestDevice,
        space: &SharedSpace,
        progress: &crate::graphics::Progress,
        address: u64,
        cause: &'static str,
    ) -> Result<(), BootFault> {
        let _fault_cut = guest.resources.native_fault_cut_window();
        let State {
            queues,
            batch,
            wake,
            render_demand,
            recording_pool,
            event_demands,
            ..
        } = &mut guest.commands;
        if !queues.contains_key(&address) {
            return Err(fault(("invalid NVN queue", address)));
        }
        if !batch.has_queue(address) {
            return Ok(());
        }
        batch.ensure_workers(recording_pool.as_ref());
        let mut gpu = Gpu {
            demand: render_demand,
            device: &mut guest.device,
            renderer: &mut guest.renderer,
            window: &mut guest.window,
            resources: &mut guest.resources,
            scene: &mut guest.scene,
            space,
            progress,
            wake,
            event_demands,
            accepted_submission: false,
            woke_event_consumer: false,
            woke_sync_consumer: false,
        };
        flush_device(queues, &mut gpu, batch, cause)?;
        Ok(())
    }

    pub(in crate::graphics::guest_commands) fn flush_for_issue(
        guest: &mut GuestDevice,
        space: &SharedSpace,
        progress: &crate::graphics::Progress,
        target: &Issue,
    ) -> Result<(), BootFault> {
        if !guest.commands.batch.contains_end(target) {
            return Ok(());
        }
        let _fault_cut = guest.resources.native_fault_cut_window();
        let State {
            queues,
            batch,
            wake,
            render_demand,
            recording_pool,
            event_demands,
            ..
        } = &mut guest.commands;
        batch.ensure_workers(recording_pool.as_ref());
        let mut gpu = Gpu {
            demand: render_demand,
            device: &mut guest.device,
            renderer: &mut guest.renderer,
            window: &mut guest.window,
            resources: &mut guest.resources,
            scene: &mut guest.scene,
            space,
            progress,
            wake,
            event_demands,
            accepted_submission: false,
            woke_event_consumer: false,
            woke_sync_consumer: false,
        };
        flush_device(queues, &mut gpu, batch, "sync-wait-observer")?;
        Ok(())
    }
}
pub(super) use pump::{flush_for_issue, flush_queue, pump_batch, pump_one};
mod present {
    //! Queue ownership ends at the real texture-copy receipt, not a display count.
    use super::*;
    use crate::graphics::native_window::PresentJob;

    impl Gpu<'_> {
        pub(super) fn issue_present(
            &mut self,
            queue: &mut Queue,
            job: &mut Option<Box<PresentJob>>,
            end: &Issue,
        ) -> Result<Advance, BootFault> {
            // The predecessor prefix was flushed by the caller. A cancelled
            // present stays an unresolved queue position until process teardown.
            // Its slot, sync and later work cannot observe an invented copy.
            let Some(job) = job.take() else {
                return Ok(present_closed(end));
            };
            let Some(copy) = job.issue(
                self.device,
                self.renderer,
                self.scene,
                self.resources,
                self.window,
            )?
            else {
                platform::frame_trace::event(
                    "nvn_queued_present",
                    format_args!(
                        "edge=cancelled-close queue_identity={} issue={}",
                        queue.identity,
                        end.trace_key()
                    ),
                );
                return Ok(present_closed(end));
            };
            let predecessor = queue.tail.as_ref().map(nvn::Submission::value);
            platform::frame_trace::event(
                "nvn_queued_present",
                format_args!(
                    "edge=accepted queue_identity={} issue={} predecessor={predecessor:?} copy={}",
                    queue.identity,
                    end.trace_key(),
                    copy.value()
                ),
            );
            self.accepted_submission = true;
            self.publish(end, Some(copy.clone()))?;
            queue.tail = Some(copy);
            self.resources.report_sampled_history();
            Ok(Advance::Complete)
        }
    }

    fn present_closed(end: &Issue) -> Advance {
        Advance::Blocked(Block::Issue("present-closed", end.trace_key() as u64))
    }
}
mod retirement;
pub(super) use retirement::Cuts;
pub(in crate::graphics) use retirement::PoolIssue;
mod work;
pub(super) use work::{ReservedWork, Work};

/// Runnable retains an owned queue cursor and requires an immediate resweep.
/// Only Blocked denotes a dependency that can park the progress worker.
pub(super) enum Advance {
    Complete,
    Runnable,
    Blocked(Block),
}

pub(super) enum Block {
    Issue(&'static str, u64),
    GuestWord(u64),
    DeviceEvent(u64),
    Physical(nvn::Submission, &'static str),
    Observation(nvn::HostObservation, &'static str),
    Publish(u64),
}

impl Block {
    pub(super) fn wait_trace(&self) -> Option<(u64, &'static str)> {
        match self {
            Self::Physical(receipt, origin) => Some((receipt.value(), *origin)),
            Self::Observation(receipt, origin) => Some((receipt.value(), *origin)),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Cursor {
    predicate: super::predicate::Cursor,
    batch_cpu: super::predicate::BatchCursor,
    point: usize,
    program: usize,
    remaining_syncs: usize,
}

impl Cursor {
    fn drive(
        &mut self,
        span: IssueSpan<'_>,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Advance, BootFault> {
        let IssueSpan {
            commands: list,
            ordinal,
            syncs,
            retiring,
            ..
        } = span;
        while let Some((end, point)) = list.points.get(self.point) {
            if let Some(advance) = ready_prefix(list, &mut self.program, *end, native, queue, gpu)?
            {
                return Ok(advance);
            }
            if let Some(cause) = native.should_feed_gpu(queue.tail.as_ref())? {
                flush(queue, gpu, native, cause)?;
            }
            retiring.publish(self.point, queue, gpu, native)?;
            let pending = match point {
                Point::Conditional {
                    test,
                    programs,
                    points,
                    scene_window_reference,
                    input_plan,
                } => {
                    if let Some(program) = self.predicate.metadata_dependency(
                        queue.identity,
                        self.point,
                        ordinal,
                        *test,
                    ) {
                        return Ok(Advance::Blocked(Block::Issue(
                            "predicate-metadata",
                            program,
                        )));
                    }
                    // Fresh predicates can join even an empty prefix. An
                    // interrupted CPU observation must finish its original
                    // operand pair instead of being replaced by a new preview.
                    let operands = if self.predicate.pending() {
                        None
                    } else {
                        // Prepare earlier unconditional work once before
                        // optional admission, preserving its first fault.
                        if !native.prepare(gpu)? {
                            flush(queue, gpu, native, "guarded-image-import")?;
                            continue;
                        }
                        native.prefix.classify(
                            gpu.resources,
                            gpu.space,
                            test.address(),
                            queue.tail.as_ref().map(nvn::Submission::value),
                            &native.programs,
                        )
                    };
                    let run = match operands {
                        Some(OrderedPredicate::Cpu([a, b])) => Some(test.compare(a, b)),
                        Some(OrderedPredicate::Device(words))
                            if *programs == 1 && *points == 0 && !scene_window_reference =>
                        {
                            use super::predicate::DeviceGate;
                            match test.try_device(
                                gpu,
                                words,
                                &list.programs[self.program],
                                &native.programs,
                                queue.tail.as_ref().map(nvn::Submission::value),
                                &mut native.preparation,
                                input_plan.as_ref(),
                            ) {
                                DeviceGate::Ready(gated) => {
                                    platform::frame_trace::event(
                                        "nvn_predicate_device",
                                        format_args!(
                                            "queue={} point={} fragment={} test={test:?} prefix={}",
                                            queue.identity,
                                            self.point,
                                            ordinal,
                                            native.programs.len()
                                        ),
                                    );
                                    native.note_queue(queue.address);
                                    native.push_gate(gated, gpu)?;
                                    self.program += 1;
                                    self.point += 1;
                                    continue;
                                }
                                DeviceGate::Metadata(wait) => {
                                    let program = wait.identity();
                                    self.predicate.wait_for_metadata(wait);
                                    platform::frame_trace::event(
                                        "nvn_predicate_device",
                                        format_args!(
                                            "phase=metadata-wait queue={} point={} fragment={} program={program} test={test:?}",
                                            queue.identity, self.point, ordinal
                                        ),
                                    );
                                    // A pending body does not hold an earlier
                                    // ready prefix or create a host observer.
                                    if !native.is_empty()
                                        && (native.programs.len() >= 48
                                            || native.gpu_idle(queue.tail.as_ref())?)
                                    {
                                        flush(queue, gpu, native, "predicate-metadata")?;
                                    }
                                    return Ok(Advance::Blocked(Block::Issue(
                                        "predicate-metadata",
                                        program,
                                    )));
                                }
                                DeviceGate::Declined => None,
                            }
                        }
                        _ => None,
                    };
                    let decision = if let Some(run) = run {
                        Ok(run)
                    } else {
                        flush(queue, gpu, native, "render-predicate")?;
                        let decision = self.predicate.observe((self.point, None), *test, gpu)?;
                        self.predicate.trace_cpu(
                            queue.identity,
                            *test,
                            &decision,
                            &list.programs[self.program..self.program + programs],
                            *points,
                        );
                        decision
                    };
                    match decision {
                        Ok(run) => {
                            if !run {
                                self.program += programs;
                                self.point += points;
                            } else if let Some(plan) = input_plan {
                                gpu.resources
                                    .retain_conditional_plan(&list.programs[self.program], plan);
                            }
                            None
                        }
                        Err(block) => Some(block),
                    }
                }
                Point::ConditionalBatch { gates, input_plan } => {
                    match self.batch_cpu.drive(
                        &mut self.predicate,
                        self.point,
                        ordinal,
                        gates,
                        &list.programs[self.program],
                        input_plan.as_ref(),
                        queue,
                        gpu,
                        native,
                    )? {
                        super::predicate::BatchStep::AdvanceProgram => {
                            self.program += 1;
                            self.point += 1;
                            continue;
                        }
                        super::predicate::BatchStep::Retry => continue,
                        super::predicate::BatchStep::Return(advance) => return Ok(advance),
                        super::predicate::BatchStep::Block(block) => Some(block),
                    }
                }
                Point::Failure(error) => {
                    flush(queue, gpu, native, "failure")?;
                    return Err((**error).clone());
                }
                Point::Fence(_) => {
                    assert!(self.remaining_syncs != 0, "unlinked NVN fence");
                    let Some(SyncAction::Fence(receipt)) = syncs.pop_front() else {
                        unreachable!("linked NVN fence");
                    };
                    self.remaining_syncs -= 1;
                    native.reservation_end(&receipt, queue, gpu)?;
                    None
                }
                Point::Wait(_) => {
                    assert!(self.remaining_syncs != 0, "unlinked NVN wait");
                    let Some(SyncAction::Wait(receipt)) = syncs.front() else {
                        unreachable!("linked NVN wait");
                    };
                    let ready = if let Some(receipt) = receipt {
                        queue_wait(queue, gpu, native, receipt)?
                    } else {
                        true
                    };
                    if ready {
                        syncs.pop_front();
                        self.remaining_syncs -= 1;
                        None
                    } else {
                        let Some(SyncAction::Wait(Some(receipt))) = syncs.front() else {
                            unreachable!("blocked NVN sync wait");
                        };
                        Some(Block::Issue("embedded-sync", receipt.trace_key() as u64))
                    }
                }
                Point::Engine(engine) => {
                    if *engine != queue.engine {
                        native.note_queue(queue.address);
                        native.push(gpu.device.barrier_program().map_err(fault)?);
                        queue.engine = *engine;
                    }
                    None
                }
                Point::Event(action) => events::advance(action, queue, gpu, native)?,
                Point::Scene(marker) => {
                    if matches!(&**marker, native_scene::Marker::Composite { .. })
                        && native.has_scene_op
                        && gpu
                            .scene
                            .as_ref()
                            .is_none_or(native_scene::State::needs_origin_flush)
                    {
                        // Composite::camera_pending requires the Origin capture
                        // receipt to have been accepted when GPU camera readback
                        // is needed. CPU-authoritative SdkCamera skips this cut.
                        flush(queue, gpu, native, "scene-origin")?;
                    }
                    let Some(scene) = gpu.scene.as_mut() else {
                        return Err(fault("native FSR marker on a disabled scene"));
                    };
                    match marker.materialize(
                        scene,
                        gpu.device,
                        gpu.resources,
                        gpu.space,
                        &native.programs,
                    )? {
                        Materialize::Unrelated => None,
                        Materialize::SlotBusy(receipt) => {
                            flush(queue, gpu, native, "scene-slot")?;
                            Some(Block::Physical(receipt, "scene-slot"))
                        }
                        Materialize::CameraPending(receipt) => {
                            flush(queue, gpu, native, "scene-camera")?;
                            Some(Block::Physical(receipt, "scene-camera"))
                        }
                        Materialize::Native {
                            program,
                            publishes_canvas: false,
                        } => {
                            native.note_queue(queue.address);
                            native.push(program);
                            native.has_scene_op = true;
                            None
                        }
                        Materialize::Native {
                            program,
                            publishes_canvas: true,
                        } => {
                            // Append the final full-canvas writer to the active
                            // DeviceBatch and flush once instead of splitting
                            // into two separate Vulkan submits.
                            native.note_queue(queue.address);
                            native.push(program);
                            native.has_scene_op = true;
                            flush(queue, gpu, native, "scene-canvas")?;
                            let receipt = queue
                                .tail
                                .clone()
                                .ok_or_else(|| fault("missing scene canvas receipt"))?;
                            gpu.scene.as_mut().unwrap().accepted(gpu.device, receipt)?;
                            None
                        }
                    }
                }
            };
            if let Some(block) = pending {
                return Ok(Advance::Blocked(block));
            }
            self.point += 1;
            if gpu.completed_cut(native) {
                return Ok(Advance::Runnable);
            }
        }
        if let Some(advance) = ready_prefix(
            list,
            &mut self.program,
            list.programs.len(),
            native,
            queue,
            gpu,
        )? {
            return Ok(advance);
        }
        retiring.publish(self.point, queue, gpu, native)?;
        Ok(Advance::Complete)
    }
}

pub(super) struct Gpu<'a> {
    pub(super) demand: &'a super::render::Demand,
    pub device: &'a mut nvn::Device,
    renderer: &'a mut vk::GameRenderer,
    window: &'a mut crate::graphics::native_window::State,
    pub resources: &'a mut Resources,
    pub scene: &'a mut Option<native_scene::State>,
    pub space: &'a SharedSpace,
    pub progress: &'a crate::graphics::Progress,
    pub wake: &'a crate::native_threads::Wake,
    pub event_demands: &'a mut EventDemands,
    pub accepted_submission: bool,
    pub woke_event_consumer: bool,
    pub woke_sync_consumer: bool,
}

impl Gpu<'_> {
    fn completed_cut(&self, native: &Ready) -> bool {
        // Successful submission commits alias/guard/receipt authority before the
        // accumulator becomes empty. Never lend an unsubmitted Ready across
        // SDK admission: its grouping proof excludes new fragment observers.
        self.accepted_submission && native.is_empty()
    }

    fn publish(&self, issue: &Issue, receipt: Option<nvn::Submission>) -> Result<(), BootFault> {
        let value = receipt.as_ref().map(nvn::Submission::value);
        let observers = issue.publish(receipt)?;
        platform::frame_trace::event(
            "nvn_issue_receipt",
            format_args!("issue={} submission={value:?}", issue.trace_key()),
        );
        if observers {
            self.progress.guest.notify();
            self.wake.notify();
        }
        Ok(())
    }

    fn advance_with(
        &mut self,
        queue: &mut Queue,
        native: &mut Ready,
    ) -> Result<Advance, BootFault> {
        if native.flush_requested {
            native.flush_requested = false;
            flush(queue, self, native, "pool-retirement")?;
        }
        while let Some(mut work) = queue.work.pop_front() {
            let advance = match &mut work {
                Work::Preparing(prepared) => prepared.drive(queue, self, native)?,
                Work::Present { job, end } => {
                    flush(queue, self, native, "queued-present")?;
                    self.issue_present(queue, job, end)?
                }
                Work::Wait { source, end } => {
                    if queue_wait(queue, self, native, source)? {
                        native.reservation_end(end, queue, self)?;
                        Advance::Complete
                    } else {
                        Advance::Blocked(Block::Issue("queue-sync", source.trace_key() as u64))
                    }
                }
            };
            if !matches!(&advance, Advance::Complete) {
                if native.is_empty() {
                    native.retire_owners(self);
                }
                queue.work.push_front(work);
                return Ok(advance);
            }
            if self.completed_cut(native) && !queue.work.is_empty() {
                native.retire_owners(self);
                return Ok(Advance::Runnable);
            }
        }
        // Leave the unified DeviceBatch open while other queues may append
        // work in the same sweep; pump_batch/pump_one flushes when idle.
        Ok(Advance::Complete)
    }
}

fn queue_wait(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    native: &mut Ready,
    issue: &Issue,
) -> Result<bool, BootFault> {
    if native.contains_end(issue) {
        // Producer fence is already recorded earlier in this same DeviceBatch;
        // FIFO execution on timeline=1 satisfies ordering with zero flush.
        return Ok(true);
    }
    let Some(issued) = issue.receipt()? else {
        // Yield to the producer queue in the same sweep without flushing
        // DeviceBatch; pump_batch flushes before parking if no queue advances.
        return Ok(false);
    };
    if let Some(receipt) = issued {
        if !native.retain_wait(gpu, &receipt)? {
            flush(queue, gpu, native, "sync-wait-cut")?;
            native.wait_after(receipt.clone());
        }
        native.note_queue(queue.address);
        platform::frame_trace::event(
            "nvn_sync_wait_retained",
            format_args!(
                "queue_identity={} issue={} producer={}",
                queue.identity,
                issue.trace_key(),
                receipt.value(),
            ),
        );
    }
    Ok(true)
}
