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
mod event_demands;
pub(super) use event_demands::EventDemands;
mod events;
pub(super) use events::DelayedWait;
mod issue;
pub(super) use issue::{Ready, flush};
use issue::ready_prefix;
mod pump;
pub(super) use pump::pump_one;
mod present;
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
        reservation: usize,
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
            if let (Point::Scene(marker), Some(scene)) = (point, gpu.scene.as_mut()) {
                marker.nominate_lineage(scene, gpu.device, gpu.resources);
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
                            gpu.device.scene_window_gate(run, format_args!(
                                    "fragment={} point={} reference={} program_count={programs} {test:?}",
                                    ordinal, self.point, scene_window_reference
                                ));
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
                Point::SceneWindowDisabled => {
                    gpu.device.scene_window_gate(
                        false,
                        format_args!(
                            "fragment={} point={} reference=true static_render_disable=true",
                            ordinal, self.point,
                        ),
                    );
                    None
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
                Point::Event(action) => {
                    let origin = events::Origin {
                        reservation,
                        fragment: ordinal,
                        point: self.point,
                    };
                    events::advance(action, queue, gpu, native, origin)?
                }
                Point::Scene(marker) => {
                    flush(queue, gpu, native, "scene-marker")?;
                    let Some(scene) = gpu.scene.as_mut() else {
                        return Err(fault("native FSR marker on a disabled scene"));
                    };
                    match marker.materialize(scene, gpu.device, gpu.resources)? {
                        Materialize::Unrelated => None,
                        Materialize::SlotBusy(receipt) => {
                            Some(Block::Physical(receipt, "scene-slot"))
                        }
                        Materialize::CameraPending(receipt) => {
                            Some(Block::Physical(receipt, "scene-camera"))
                        }
                        Materialize::Native {
                            program,
                            publishes_canvas: false,
                        } => {
                            native.push(program);
                            None
                        }
                        Materialize::Native {
                            program,
                            publishes_canvas: true,
                        } => {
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
        let mut native = Ready::new(self.recording_pool.cloned());
        while let Some(mut work) = queue.work.pop_front() {
            let advance = match &mut work {
                Work::Preparing(prepared) => prepared.drive(queue, self, &mut native)?,
                Work::Present { job, end } => {
                    flush(queue, self, &mut native, "queued-present")?;
                    self.issue_present(queue, job, end)?
                }
                Work::Wait { source, end } => {
                    if queue_wait(queue, self, &mut native, source)? {
                        native.reservation_end(end, queue, self)?;
                        Advance::Complete
                    } else {
                        Advance::Blocked(Block::Issue("queue-sync", source.trace_key() as u64))
                    }
                }
            };
            if !matches!(&advance, Advance::Complete) {
                debug_assert!(native.is_empty());
                native.retire_owners(self);
                queue.work.push_front(work);
                return Ok(advance);
            }
            if self.completed_cut(&native) && !queue.work.is_empty() {
                native.retire_owners(self);
                return Ok(Advance::Runnable);
            }
        }
        issue::idle(queue, self, &mut native)?;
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
