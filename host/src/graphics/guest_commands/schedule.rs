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
    use std::collections::BTreeMap;

    #[derive(Default)]
    pub(in crate::graphics::guest_commands) struct EventDemands {
        blocked: BTreeMap<u32, Wait>,
    }

    struct Wait {
        address: u64,
        physical: u64,
        backing: u64,
        expected: u32,
        wrap: bool,
    }

    impl EventDemands {
        pub fn blocked(&mut self, queue: u32, word: &EventWord, expected: u32, wrap: bool) {
            // pump_one retires the previous condition before advancing this exact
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
use issue::ready_prefix;
pub(super) use issue::{Ready, flush};
mod pump {
    //! Requalify the queue and publish its latest readiness under SDK ownership.
    use super::super::GuestDevice;
    use super::*;

    pub(in crate::graphics::guest_commands) fn pump_one(
        guest: &mut GuestDevice,
        space: &SharedSpace,
        progress: &crate::graphics::Progress,
        address: u64,
    ) -> Result<Advance, BootFault> {
        let _fault_cut = guest.resources.native_fault_cut_window();
        let State {
            queues,
            pending,
            wake,
            render_demand,
            recording_pool,
            event_demands,
            ..
        } = &mut guest.commands;
        let queue = queues
            .get_mut(&address)
            .ok_or_else(|| fault(("invalid NVN queue", address)))?;
        // Only the current blocked operation can nominate a producer cut.
        event_demands.clear(queue.identity);
        let advance = Gpu {
            demand: render_demand,
            device: &mut guest.device,
            renderer: &mut guest.renderer,
            window: &mut guest.window,
            resources: &mut guest.resources,
            scene: &mut guest.scene,
            space,
            progress,
            wake,
            recording_pool: recording_pool.as_ref(),
            event_demands,
            accepted_submission: false,
        }
        .advance(queue)?;
        let cross_queue_wait = matches!(
            &advance,
            Advance::Blocked(
                Block::Issue("queue-sync" | "embedded-sync", _)
                    | Block::GuestWord(_)
                    | Block::Publish(_)
                    | Block::Physical(_, "event-condition" | "event-value")
            )
        );
        if cross_queue_wait {
            let mut flushed_other = false;
            let other_addresses: Vec<u64> = queues
                .iter()
                .filter(|&(&other, q)| other != address && !q.ready.is_empty())
                .map(|(&other, _)| other)
                .collect();
            for other in other_addresses {
                if let Some(other_queue) = queues.get_mut(&other) {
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
                        recording_pool: recording_pool.as_ref(),
                        event_demands,
                        accepted_submission: false,
                    };
                    let mut native = std::mem::take(&mut other_queue.ready);
                    native.ensure_workers(gpu.recording_pool);
                    let result = flush(other_queue, &mut gpu, &mut native, "cross-queue-observer");
                    other_queue.ready = native;
                    result?;
                    flushed_other = true;
                }
            }
            if flushed_other {
                return Ok(Advance::Runnable);
            }
        }
        if matches!(&advance, Advance::Complete) {
            pending.remove(&address);
        }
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
            wake,
            render_demand,
            recording_pool,
            event_demands,
            ..
        } = &mut guest.commands;
        let queue = queues
            .get_mut(&address)
            .ok_or_else(|| fault(("invalid NVN queue", address)))?;
        if queue.ready.is_empty() {
            return Ok(());
        }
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
            recording_pool: recording_pool.as_ref(),
            event_demands,
            accepted_submission: false,
        };
        let mut native = std::mem::take(&mut queue.ready);
        native.ensure_workers(gpu.recording_pool);
        let result = flush(queue, &mut gpu, &mut native, cause);
        queue.ready = native;
        result
    }

    pub(in crate::graphics::guest_commands) fn flush_for_issue(
        guest: &mut GuestDevice,
        space: &SharedSpace,
        progress: &crate::graphics::Progress,
        target: &Issue,
    ) -> Result<(), BootFault> {
        let address = guest
            .commands
            .queues
            .iter()
            .find(|&(_, queue)| queue.ready.contains_end(target))
            .map(|(&address, _)| address);
        if let Some(address) = address {
            flush_queue(guest, space, progress, address, "sync-wait-observer")?;
        }
        Ok(())
    }
}
pub(super) use pump::{flush_for_issue, flush_queue, pump_one};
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
                        debug_assert!(native.is_empty());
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
                                    flush(queue, gpu, native, "predicate-metadata")?;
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
                        native.push(gpu.device.barrier_program().map_err(fault)?);
                        queue.engine = *engine;
                    }
                    None
                }
                Point::Event(action) => events::advance(action, queue, gpu, native)?,
                Point::Scene(marker) => {
                    if matches!(&**marker, native_scene::Marker::Composite { .. })
                        && native.has_scene_op
                    {
                        // Composite::camera_pending requires the Origin capture
                        // receipt to have been accepted before observing it.
                        flush(queue, gpu, native, "scene-origin")?;
                    }
                    let Some(scene) = gpu.scene.as_mut() else {
                        return Err(fault("native FSR marker on a disabled scene"));
                    };
                    match marker.materialize(scene, gpu.device, gpu.resources)? {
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
                            native.push(program);
                            native.has_scene_op = true;
                            None
                        }
                        Materialize::Native {
                            program,
                            publishes_canvas: true,
                        } => {
                            flush(queue, gpu, native, "scene-canvas")?;
                            let receipt =
                                gpu.resources.submit_on(gpu.device, gpu.space, &[program])?;
                            gpu.accepted_submission = true;
                            queue.tail = Some(receipt.clone());
                            gpu.scene.as_mut().unwrap().accepted(gpu.device, receipt)?;
                            None
                        }
                    }
                }
            };
            if let Some(block) = pending {
                debug_assert!(native.is_empty());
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
    pub recording_pool: Option<&'a Arc<nvn::RecordingPool>>,
    pub event_demands: &'a mut EventDemands,
    pub accepted_submission: bool,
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

    pub fn advance(&mut self, queue: &mut Queue) -> Result<Advance, BootFault> {
        let mut native = std::mem::take(&mut queue.ready);
        native.ensure_workers(self.recording_pool);
        let result = self.advance_with(queue, &mut native);
        queue.ready = native;
        result
    }

    fn advance_with(&mut self, queue: &mut Queue, native: &mut Ready) -> Result<Advance, BootFault> {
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
                debug_assert!(native.preparation.is_empty());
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
        issue::idle(queue, self, native)?;
        Ok(Advance::Complete)
    }
}

fn queue_wait(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    native: &mut Ready,
    issue: &Issue,
) -> Result<bool, BootFault> {
    let issued = match issue.receipt()? {
        Some(issued) => issued,
        None => {
            // Never hold a ready prefix behind an unpublished producer.
            flush(queue, gpu, native, "sync-producer-pending")?;
            let Some(issued) = issue.receipt()? else {
                return Ok(false);
            };
            issued
        }
    };
    if let Some(receipt) = issued {
        if !native.retain_wait(gpu, &receipt)? {
            flush(queue, gpu, native, "sync-wait-cut")?;
            native.wait_after(receipt.clone());
        }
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
