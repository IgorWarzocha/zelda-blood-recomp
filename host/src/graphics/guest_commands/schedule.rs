//! A queue's accepted logical work may outlive the submitting CPU call.
//! Keep the cursor over sealed Vulkan programs and sparse ordering points.
use super::{BootFault, GuestDevice, Point, State, fault, list::Native, queue::Queue, sync::Issue};
use crate::graphics::{
    guest_memory::Resources,
    native_scene::{self, Materialize},
};
use crate::map::SharedSpace;
use std::{borrow::Cow, collections::VecDeque, sync::Arc};
mod retirement;
pub(in crate::graphics) use retirement::PoolIssue;

pub(super) enum Block {
    Issue(&'static str, u64),
    GuestWord(u64),
    Physical(nvn::Submission),
    Publish(u64),
}

pub(super) enum Work {
    Batch(Batch),
    Wait { source: Issue, end: Issue },
    Preparing(Arc<super::queue::Reservation>),
}

pub(super) struct Batch {
    predicate: super::predicate::Cursor,
    lists: Vec<Arc<Native>>,
    syncs: VecDeque<SyncAction>,
    list: usize,
    point: usize,
    program: usize,
    pub end: Issue,
    retiring: retirement::Cuts,
}

enum SyncAction {
    Fence(Issue),
    Wait(Option<Issue>),
}

impl Work {
    pub fn end(&self) -> &Issue {
        match self {
            Self::Batch(batch) => &batch.end,
            Self::Wait { end, .. } => end,
            Self::Preparing(reservation) => &reservation.end,
        }
    }
}

impl Batch {
    pub fn new(
        lists: Vec<Arc<Native>>,
        plan: &mut super::sync::SyncPlan,
    ) -> Result<Self, BootFault> {
        // A rejected fragment must not leave its earlier fences published with
        // no accepted producer. Later fragments keep their reservation order.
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
            retiring: retirement::Cuts::default(),
        })
    }

    fn drive(&mut self, queue: &mut Queue, gpu: &mut Gpu<'_>) -> Result<Option<Block>, BootFault> {
        let mut native = Cow::Borrowed(&[][..]);
        let mut prefix = crate::graphics::guest_memory::PredicatePrefix::default();
        while let Some(list) = self.lists.get(self.list) {
            while let Some((end, point)) = list.points.get(self.point) {
                if let Some(block) =
                    ready_prefix(list, &mut self.program, *end, &mut native, queue, gpu)?
                {
                    return Ok(Some(block));
                }
                self.retiring
                    .publish(self.list, self.point, queue, gpu, &mut native)?;
                let pending = match point {
                    Point::Conditional {
                        test,
                        programs,
                        points,
                        scene_window_reference,
                    } => {
                        let independent = (!native.is_empty())
                            .then(|| {
                                test.independent(
                                    &mut prefix,
                                    gpu,
                                    queue.tail.as_ref().map(nvn::Submission::value),
                                    &native,
                                )
                            })
                            .flatten();
                        let decision = if let Some(enabled) = independent {
                            Ok(enabled)
                        } else {
                            flush(queue, gpu, &mut native, "render-predicate")?;
                            self.predicate.observe(*test, gpu)?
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
                        flush(queue, gpu, &mut native, "failure")?;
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
                                native.to_mut().push(program);
                                None
                            }
                            Ok(None) => {
                                flush(queue, gpu, &mut native, "pipeline-pending")?;
                                Some(Block::Issue(
                                    "pipeline",
                                    Arc::as_ptr(recording) as usize as u64,
                                ))
                            }
                            Err(error) => {
                                flush(queue, gpu, &mut native, "pipeline-error")?;
                                return Err(error);
                            }
                        }
                    }
                    Point::Fence(_) => {
                        flush(queue, gpu, &mut native, "fence")?;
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
                            flush(queue, gpu, &mut native, "wait")?;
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
                            native
                                .to_mut()
                                .push(gpu.device.barrier_program().map_err(fault)?);
                            queue.engine = *engine;
                        }
                        None
                    }
                    Point::Event(action) => {
                        let cause = match action {
                            super::events::Action::Signal { .. } => "signal-event",
                            super::events::Action::Wait { .. } => "wait-event",
                        };
                        flush(queue, gpu, &mut native, cause)?;
                        // A signal publishes prior work. A wait only gates the
                        // suffix: the prefix is already submitted in order, and
                        // EventWord returns Publish if the word itself is guarded.
                        if matches!(action, super::events::Action::Signal { .. })
                            && let Some(tail) = &queue.tail
                            && !tail.completed().map_err(fault)?
                        {
                            Some(Block::Physical(tail.clone()))
                        } else {
                            match action.observe(
                                queue.identity,
                                queue.tail.as_ref().map(nvn::Submission::value),
                                gpu.space,
                                gpu.resources,
                            )? {
                                Some(true) => {
                                    if matches!(action, super::events::Action::Signal { .. }) {
                                        gpu.wake.notify();
                                    }
                                    None
                                }
                                Some(false) => Some(Block::GuestWord(action.word().address())),
                                None => Some(Block::Publish(action.word().address())),
                            }
                        }
                    }
                    Point::Scene(marker) => {
                        flush(queue, gpu, &mut native, "scene-marker")?;
                        let Some(scene) = gpu.scene.as_mut() else {
                            return Err(fault("native FSR marker on a disabled scene"));
                        };
                        match marker.materialize(scene, gpu.device, gpu.resources)? {
                            Materialize::Unrelated => None,
                            Materialize::SlotBusy(receipt) => Some(Block::Physical(receipt)),
                            Materialize::Native {
                                program,
                                publishes_canvas: false,
                            } => {
                                native.to_mut().push(program);
                                None
                            }
                            Materialize::Native {
                                program,
                                publishes_canvas: true,
                            } => {
                                let receipt =
                                    gpu.resources.submit_on(gpu.device, gpu.space, &[program])?;
                                gpu.issued_programs += 1;
                                queue.tail = Some(receipt.clone());
                                gpu.scene.as_mut().unwrap().accepted(gpu.device, receipt)?;
                                None
                            }
                        }
                    }
                };
                if pending.is_some() {
                    debug_assert!(native.is_empty());
                    return Ok(pending);
                }
                self.point += 1;
            }
            if let Some(block) = ready_prefix(
                list,
                &mut self.program,
                list.programs.len(),
                &mut native,
                queue,
                gpu,
            )? {
                return Ok(Some(block));
            }
            self.retiring
                .publish(self.list, self.point, queue, gpu, &mut native)?;
            self.list += 1;
            self.point = 0;
            self.program = 0;
        }
        flush(queue, gpu, &mut native, "batch-end")?;
        gpu.publish(&self.end, queue.tail.clone())?;
        Ok(None)
    }
}

pub(super) struct Gpu<'a> {
    pub(super) demand: &'a super::render::Demand,
    pub device: &'a mut nvn::Device,
    pub resources: &'a mut Resources,
    pub scene: &'a mut Option<native_scene::State>,
    pub space: &'a SharedSpace,
    pub progress: &'a crate::graphics::Progress,
    pub wake: &'a crate::native_threads::Wake,
    pub recording_pool: Option<&'a nvn::RecordingPool>,
    pub issued_programs: usize,
}

impl Gpu<'_> {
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

    pub fn advance(&mut self, queue: &mut Queue) -> Result<Option<Block>, BootFault> {
        while let Some(mut work) = queue.work.pop_front() {
            let blocked = match &mut work {
                Work::Batch(batch) => batch.drive(queue, self)?,
                Work::Wait { source, end } => {
                    if queue_wait(queue, self.device, source)? {
                        self.publish(end, queue.tail.clone())?;
                        None
                    } else {
                        Some(Block::Issue("queue-sync", source.trace_key() as u64))
                    }
                }
                Work::Preparing(reservation) => match reservation.next()? {
                    super::queue::Fragment::Batch(batch) => {
                        // The reservation remains after every published prefix.
                        // Later queue work cannot pass its unfinished suffix.
                        queue.work.push_front(work);
                        queue.work.push_front(Work::Batch(batch));
                        continue;
                    }
                    super::queue::Fragment::Closed => {
                        self.publish(&reservation.end, queue.tail.clone())?;
                        None
                    }
                    super::queue::Fragment::Waiting => Some(Block::Issue(
                        "reservation",
                        reservation.end.trace_key() as u64,
                    )),
                },
            };
            if blocked.is_some() {
                queue.waiting_word = matches!(blocked, Some(Block::GuestWord(_)));
                queue.work.push_front(work);
                return Ok(blocked);
            }
            if let Work::Batch(batch) = work {
                let programs = batch.lists.iter().map(|list| list.programs.len()).sum();
                self.device.release_issue_owners(programs, batch.lists);
            }
        }
        queue.waiting_word = false;
        Ok(None)
    }
}

pub(super) fn pump_one(
    guest: &mut GuestDevice,
    space: &SharedSpace,
    progress: &crate::graphics::Progress,
    address: u64,
) -> Result<Option<Block>, BootFault> {
    let State {
        queues,
        pending,
        wake,
        render_demand,
        recording_pool,
        ..
    } = &mut guest.commands;
    let queue = queues
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN queue", address)))?;
    let blocked = Gpu {
        demand: render_demand,
        device: &mut guest.device,
        resources: &mut guest.resources,
        scene: &mut guest.scene,
        space,
        progress,
        wake,
        recording_pool: recording_pool.as_deref(),
        issued_programs: 0,
    }
    .advance(queue)?;
    if blocked.is_none() {
        pending.remove(&address);
    }
    Ok(blocked)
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

fn append<'a>(batch: &mut Cow<'a, [nvn::Program]>, programs: &'a [nvn::Program]) {
    if programs.is_empty() {
        return;
    }
    if batch.is_empty() {
        *batch = Cow::Borrowed(programs);
    } else {
        batch.to_mut().extend_from_slice(programs);
    }
}

fn ready_prefix<'a>(
    list: &'a Native,
    program: &mut usize,
    end: usize,
    batch: &mut Cow<'a, [nvn::Program]>,
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
) -> Result<Option<Block>, BootFault> {
    while *program < end {
        let start = *program;
        *program += list.programs[start..end]
            .iter()
            .take_while(|p| !p.has_retained_preparation())
            .count();
        append(batch, &list.programs[start..*program]);
        if *program == end {
            break;
        }
        match list.programs[*program].prepared() {
            Ok(Some(ready)) => {
                batch.to_mut().push(ready);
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

fn flush(
    queue: &mut Queue,
    gpu: &mut Gpu<'_>,
    batch: &mut Cow<'_, [nvn::Program]>,
    cause: &'static str,
) -> Result<(), BootFault> {
    if !batch.is_empty() {
        let receipt = gpu.resources.submit_on(gpu.device, gpu.space, batch)?;
        gpu.issued_programs += batch.len();
        platform::frame_trace::event(
            "nvn_issue_cut",
            format_args!(
                "cause={cause} queue_identity={} batch={} programs={}",
                queue.identity,
                receipt.value(),
                batch.len()
            ),
        );
        queue.tail = Some(receipt);
        *batch = Cow::Borrowed(&[]);
    }
    Ok(())
}
