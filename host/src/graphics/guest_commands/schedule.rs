//! A queue's accepted logical work may outlive the submitting CPU call.
//! Keep the cursor over sealed Vulkan programs and sparse ordering points.
use super::{BootFault, Point, State, fault, list::Native, queue::Queue, sync::Issue};
use crate::graphics::{
    guest_memory::{OrderedPredicate, Resources},
    native_scene::{self, Materialize},
};
use crate::map::SharedSpace;
use std::{collections::VecDeque, sync::Arc};
mod event_demands;
pub(super) use event_demands::EventDemands;
mod events;
pub(super) use events::DelayedWait;
mod issue;
use issue::{Ready, flush, ready_prefix};
mod pump;
pub(super) use pump::pump_one;
mod retirement;
pub(in crate::graphics) use retirement::PoolIssue;
mod work;
pub(super) use work::Work;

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
    Publish(u64),
}

pub(super) struct Batch {
    predicate: super::predicate::Cursor,
    lists: Vec<Arc<Native>>,
    syncs: VecDeque<SyncAction>,
    list: usize,
    point: usize,
    program: usize,
    pub end: Issue,
    reservation: usize,
    retiring: retirement::Cuts,
}

enum SyncAction {
    Fence(Issue),
    Wait(Option<Issue>),
}

impl Batch {
    pub fn new(
        lists: Vec<Arc<Native>>,
        plan: &mut super::sync::SyncPlan,
        reservation: usize,
    ) -> Result<Self, BootFault> {
        // Logical fence Issues already belong to this accepted producer.
        // Qualify the whole fragment before consuming its ordered occurrences.
        plan.check(
            lists
                .iter()
                .flat_map(|list| list.points.iter().map(|(_, point)| point)),
        )?;
        let mut syncs = VecDeque::new();
        for (_, point) in lists.iter().flat_map(|list| &list.points) {
            match point {
                Point::Fence(sync) => {
                    let issue = plan.fence(sync)?;
                    syncs.push_back(SyncAction::Fence(issue));
                }
                Point::Wait(sync) => syncs.push_back(SyncAction::Wait(plan.wait(sync)?)),
                _ => {}
            }
        }
        Ok(Self {
            predicate: Default::default(),
            lists,
            syncs,
            list: 0,
            point: 0,
            program: 0,
            end: Issue::pending(),
            reservation,
            retiring: retirement::Cuts::default(),
        })
    }

    fn drive(
        &mut self,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Advance, BootFault> {
        while let Some(list) = self.lists.get(self.list) {
            while let Some((end, point)) = list.points.get(self.point) {
                if let Some(block) =
                    ready_prefix(list, &mut self.program, *end, native, queue, gpu)?
                {
                    return Ok(Advance::Blocked(block));
                }
                if let (Point::Scene(marker), Some(scene)) = (point, gpu.scene.as_mut()) {
                    marker.nominate_lineage(scene, gpu.device, gpu.resources);
                }
                self.retiring
                    .publish(self.list, self.point, queue, gpu, native)?;
                let pending = match point {
                    Point::Conditional {
                        test,
                        programs,
                        points,
                        scene_window_reference,
                    } => {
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
                        let decision = match operands {
                            Some(OrderedPredicate::Cpu([a, b])) => Ok(test.compare(a, b)),
                            Some(OrderedPredicate::Device(words))
                                if *programs == 1
                                    && *points == 0
                                    && !scene_window_reference
                                    && let Some((gated, inputs)) = test.try_device(
                                        gpu,
                                        words,
                                        &list.programs[self.program],
                                        &native.programs,
                                        queue.tail.as_ref().map(nvn::Submission::value),
                                        &mut native.preparation,
                                    ) =>
                            {
                                platform::frame_trace::event(
                                    "nvn_predicate_device",
                                    format_args!(
                                        "queue={} test={test:?} prefix={}",
                                        queue.identity,
                                        native.programs.len()
                                    ),
                                );
                                native.push_gate(gated, inputs, gpu)?;
                                self.program += 1;
                                self.point += 1;
                                continue;
                            }
                            _ => {
                                flush(queue, gpu, native, "render-predicate")?;
                                let decision =
                                    self.predicate
                                        .observe((self.list, self.point), *test, gpu)?;
                                self.predicate.trace_cpu(
                                    queue.identity,
                                    *test,
                                    &decision,
                                    &list.programs[self.program..self.program + programs],
                                    *points,
                                );
                                decision
                            }
                        };
                        match decision {
                            Ok(run) => {
                                gpu.device.scene_window_gate(run, format_args!(
                                    "list={} point={} reference={} program_count={programs} {test:?}",
                                    self.list, self.point, scene_window_reference
                                ));
                                if !run {
                                    self.program += programs;
                                    self.point += points;
                                }
                                None
                            }
                            Err(block) => Some(block),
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
                                "list={} point={} reference=true static_render_disable=true",
                                self.list, self.point,
                            ),
                        );
                        None
                    }
                    Point::Pipeline(recording) => {
                        let records = gpu
                            .recording_pool
                            .ok_or_else(|| fault("pending NVN program without a recording pool"))?;
                        match recording.poll(gpu.device, records, |pso| gpu.demand.graphics(pso)) {
                            Ok(Some(program)) => {
                                native.push(program);
                                None
                            }
                            Ok(None) => {
                                flush(queue, gpu, native, "pipeline-pending")?;
                                Some(Block::Issue(
                                    "pipeline",
                                    Arc::as_ptr(recording) as usize as u64,
                                ))
                            }
                            Err(error) => {
                                flush(queue, gpu, native, "pipeline-error")?;
                                return Err(error);
                            }
                        }
                    }
                    Point::Fence(_) => {
                        flush(queue, gpu, native, "fence")?;
                        let Some(SyncAction::Fence(receipt)) = self.syncs.pop_front() else {
                            unreachable!("linked NVN fence");
                        };
                        gpu.publish(&receipt, queue.tail.clone())?;
                        None
                    }
                    Point::Wait(_) => {
                        let Some(SyncAction::Wait(receipt)) = self.syncs.front() else {
                            unreachable!("linked NVN wait");
                        };
                        let ready = if let Some(receipt) = receipt {
                            flush(queue, gpu, native, "wait")?;
                            queue_wait(queue, gpu.device, receipt)?
                        } else {
                            true
                        };
                        if ready {
                            self.syncs.pop_front();
                        }
                        if ready {
                            None
                        } else {
                            let Some(SyncAction::Wait(Some(receipt))) = self.syncs.front() else {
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
                            reservation: self.reservation,
                            fragment: self.end.trace_key(),
                            list: self.list,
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
            if let Some(block) = ready_prefix(
                list,
                &mut self.program,
                list.programs.len(),
                native,
                queue,
                gpu,
            )? {
                return Ok(Advance::Blocked(block));
            }
            self.retiring
                .publish(self.list, self.point, queue, gpu, native)?;
            self.list += 1;
            self.point = 0;
            self.program = 0;
            if gpu.completed_cut(native) {
                return Ok(Advance::Runnable);
            }
        }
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
    pub recording_pool: Option<&'a nvn::RecordingPool>,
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
        let mut native = Ready::default();
        while let Some(mut work) = queue.work.pop_front() {
            let advance = match &mut work {
                Work::Batch(batch) => batch.drive(queue, self, &mut native)?,
                Work::Present { job, end } => {
                    flush(queue, self, &mut native, "queued-present")?;
                    let predecessor = queue.tail.as_ref().map(nvn::Submission::value);
                    let copy = job.take().expect("original queued present").issue(
                        self.device,
                        self.renderer,
                        self.scene,
                        self.resources,
                        self.window,
                    )?;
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
                    Advance::Complete
                }
                Work::Wait { source, end } => {
                    flush(queue, self, &mut native, "queue-wait")?;
                    if queue_wait(queue, self.device, source)? {
                        self.publish(end, queue.tail.clone())?;
                        Advance::Complete
                    } else {
                        Advance::Blocked(Block::Issue("queue-sync", source.trace_key() as u64))
                    }
                }
                Work::Preparing(reservation) => match reservation.next()? {
                    super::queue::Fragment::Batch(batch) => {
                        let trace = super::prefix_trace::issue(queue.identity);
                        let key = trace.then(|| (batch.reservation, batch.end.trace_key()));
                        // The reservation remains after every published prefix.
                        // Later queue work cannot pass its unfinished suffix.
                        queue.work.push_front(work);
                        queue.work.push_front(Work::Batch(batch));
                        if let Some((reservation, fragment)) = key {
                            super::prefix_trace::event(format_args!(
                                "edge=fifo queue_identity={} reservation={reservation} fragment={fragment}",
                                queue.identity,
                            ));
                        }
                        continue;
                    }
                    super::queue::Fragment::Closed => {
                        native.reservation_end(&reservation.end, queue, self)?;
                        Advance::Complete
                    }
                    super::queue::Fragment::Failed(error) => {
                        flush(queue, self, &mut native, "realization-failure")?;
                        self.resources.report_live_images();
                        return Err(error);
                    }
                    super::queue::Fragment::Waiting => {
                        flush(queue, self, &mut native, "prefix-unavailable")?;
                        Advance::Blocked(Block::Issue(
                            "reservation",
                            reservation.end.trace_key() as u64,
                        ))
                    }
                },
            };
            if !matches!(&advance, Advance::Complete) {
                debug_assert!(native.is_empty());
                queue.waiting_word = matches!(&advance, Advance::Blocked(Block::GuestWord(_)));
                queue.work.push_front(work);
                return Ok(advance);
            }
            if let Work::Batch(batch) = work {
                native.completed(batch, queue, self)?;
            }
            if self.completed_cut(&native) && !queue.work.is_empty() {
                queue.waiting_word = false;
                return Ok(Advance::Runnable);
            }
        }
        issue::idle(queue, self, &mut native)?;
        queue.waiting_word = false;
        Ok(Advance::Complete)
    }
}

fn queue_wait(
    queue: &mut Queue,
    device: &mut nvn::Device,
    issue: &Issue,
) -> Result<bool, BootFault> {
    let Some(issued) = issue.receipt()? else {
        return Ok(false);
    };
    if let Some(receipt) = issued {
        queue.tail = Some(device.queue_wait(&receipt).map_err(fault)?);
    }
    Ok(true)
}
