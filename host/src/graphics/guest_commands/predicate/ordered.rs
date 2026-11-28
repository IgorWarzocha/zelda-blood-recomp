//! An accepted queue owns its installed Boolean independently of current
//! counter contents, recording boundaries, or later pool retirement.
use super::{Condition, Cursor};
use crate::graphics::{
    fault,
    guest_commands::{
        BootFault,
        queue::Queue,
        schedule::{Block, Gpu, Ready, flush},
    },
    guest_memory::{IssuePlan, OrderedPredicate},
};
use std::ops::Range;
mod batch;
pub(in crate::graphics::guest_commands) use batch::{Batch, BatchCursor};

#[derive(Clone)]
enum Verdict {
    Host(bool),
    Device(nvn::PredicateVerdict),
}

#[derive(Clone)]
pub(in crate::graphics::guest_commands) struct Installed {
    occurrence: u64,
    test: Condition,
    verdict: Verdict,
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) struct Body<'a> {
    pub program: &'a nvn::Program,
    pub ranges: Option<&'a [Range<usize>]>,
    pub input_plan: Option<&'a IssuePlan>,
}

pub(in crate::graphics::guest_commands) enum Decision {
    Host(bool),
    Gated,
    Retry,
    Blocked(Block),
}

impl Cursor {
    pub(in crate::graphics::guest_commands) fn install(
        &mut self,
        point: usize,
        test: Condition,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Option<Block>, BootFault> {
        if self.owner.is_none() {
            if native.full() {
                flush(queue, gpu, native, "ready-limit")?;
            }
            if !native.prepare(gpu)? {
                flush(queue, gpu, native, "predicate-setter-import")?;
            }
            let tail = queue.tail.as_ref().map(nvn::Submission::value);
            let classified = native.prefix.classify(
                gpu.resources,
                gpu.space,
                test.address,
                tail,
                &native.programs,
            );
            let ready = match classified {
                Some(OrderedPredicate::Cpu([a, b])) => Some(Verdict::Host(test.compare(a, b))),
                Some(OrderedPredicate::Device(words))
                    if gpu.device.caps().conditional_rendering =>
                {
                    if let Some(operands) = words.bind(gpu.device, test.address) {
                        let (program, verdict) = gpu
                            .device
                            .record_predicate(operands, test.not_equal)
                            .map_err(fault)?;
                        native.push(program);
                        Some(Verdict::Device(verdict))
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(verdict) = ready {
                Self::replace(queue, point, test, verdict)?;
                return Ok(None);
            }
        }
        flush(queue, gpu, native, "predicate-setter-observation")?;
        match self.observe(point, test, gpu)? {
            Ok(run) => {
                Self::replace(queue, point, test, Verdict::Host(run))?;
                Ok(None)
            }
            Err(block) => Ok(Some(block)),
        }
    }

    fn replace(
        queue: &mut Queue,
        point: usize,
        test: Condition,
        verdict: Verdict,
    ) -> Result<(), BootFault> {
        let installed = Installed::next(queue.condition.as_ref(), test, verdict)?;
        installed.trace(queue.identity, point);
        queue.condition = Some(installed);
        Ok(())
    }
}

impl Installed {
    fn next(previous: Option<&Self>, test: Condition, verdict: Verdict) -> Result<Self, BootFault> {
        let occurrence = previous
            .as_ref()
            .map_or(0, |owner| owner.occurrence)
            .checked_add(1)
            .ok_or_else(|| fault("predicate occurrence exhausted"))?;
        Ok(Self {
            occurrence,
            test,
            verdict,
        })
    }

    fn trace(&self, queue: u32, point: usize) {
        platform::frame_trace::event(
            "nvn_predicate_device",
            format_args!(
                "phase=setter queue={queue} point={point} occurrence={} device={} test={:?}",
                self.occurrence,
                matches!(&self.verdict, Verdict::Device(_)),
                self.test,
            ),
        );
    }
}

impl Cursor {
    pub(in crate::graphics::guest_commands) fn decide(
        &mut self,
        test: Condition,
        body: Option<Body<'_>>,
        queue: &mut Queue,
        gpu: &mut Gpu<'_>,
        native: &mut Ready,
    ) -> Result<Decision, BootFault> {
        let installed = queue
            .condition
            .as_ref()
            .filter(|installed| installed.test == test)
            .ok_or_else(|| fault("conditional body has no matching ordered setter"))?;
        let occurrence = installed.occurrence;
        let Verdict::Device(verdict) = &installed.verdict else {
            let Verdict::Host(run) = installed.verdict else {
                unreachable!()
            };
            return Ok(Decision::Host(run));
        };
        let verdict = verdict.clone();

        if let Some(wait) = self.metadata.as_ref() {
            if !wait.result_available() {
                return Ok(Decision::Blocked(Block::Issue(
                    "predicate-metadata",
                    wait.identity(),
                )));
            }
            self.metadata = None;
        }

        // A pending exact verdict read must finish, not be replaced by a
        // later optional requalification of the body.
        if self.read.is_none()
            && let Some(body) = body
        {
            if !native.prepare(gpu)? {
                flush(queue, gpu, native, "guarded-image-import")?;
                return Ok(Decision::Retry);
            }
            let prepared = if let Some(ranges) = body.ranges {
                body.program.prepare_predicate_batch(gpu.device, ranges)
            } else {
                body.program.prepare_predicate(gpu.device)
            };
            match prepared {
                nvn::PredicatePreparation::Metadata(wait) => {
                    let id = wait.identity();
                    self.metadata = Some(wait);
                    flush(queue, gpu, native, "predicate-metadata")?;
                    return Ok(Decision::Blocked(Block::Issue("predicate-metadata", id)));
                }
                nvn::PredicatePreparation::Ready(source) => {
                    let candidate = if body.ranges.is_some() {
                        gpu.resources.qualify_gpu_gated_batch(
                            gpu.device,
                            gpu.space,
                            source,
                            &mut native.preparation,
                            body.input_plan,
                        )
                    } else {
                        gpu.resources.qualify_gpu_gated_draw(
                            gpu.device,
                            gpu.space,
                            source,
                            &mut native.preparation,
                            body.input_plan,
                        )
                    };
                    match candidate {
                        Ok(candidate) => {
                            let bound = candidate
                                .bind_verdict(&verdict, body.ranges.map(|r| r.iter().cloned()))
                                .map_err(fault)?;
                            native.push_gate(bound, gpu)?;
                            retained_gate(queue.identity, occurrence);
                            return Ok(Decision::Gated);
                        }
                        Err("guarded-image-import") => {
                            flush(queue, gpu, native, "guarded-image-import")?;
                            return Ok(Decision::Retry);
                        }
                        Err(reason) => decline(queue.identity, reason),
                    }
                }
                nvn::PredicatePreparation::Declined(
                    "draw-pipeline-pending" | "draw-upload-pending",
                ) => {
                    flush(queue, gpu, native, "recording-pending")?;
                    match body.program.prepared(Some(&|pso| gpu.demand.pipeline(pso))) {
                        Ok(Some(_)) => return Ok(Decision::Retry),
                        Ok(None) => {
                            return Ok(Decision::Blocked(Block::Issue(
                                "recording-pending",
                                body.program.lifetime_key().0,
                            )));
                        }
                        // A failed body cannot lend a fault before its gate.
                        // The ordinary issue path delivers it if the held verdict is true.
                        Err(_) => decline(queue.identity, "gated-recording-error"),
                    }
                }
                nvn::PredicatePreparation::Declined(reason) => decline(queue.identity, reason),
            }
        }

        if self.read.is_none() {
            flush(queue, gpu, native, "predicate-verdict")?;
            self.read = Some(verdict.begin_read(gpu.device).map_err(fault)?);
        }
        let read = self.read.as_ref().unwrap();
        if !read.receipt().completed().map_err(fault)? {
            return Ok(Decision::Blocked(Block::Physical(
                read.receipt().clone(),
                "predicate-verdict",
            )));
        }
        let bytes = self.read.take().unwrap().finish().map_err(fault)?;
        let value = u32::from_le_bytes(
            bytes
                .try_into()
                .map_err(|_| fault("predicate verdict size"))?,
        );
        let run = match value {
            0 => false,
            1 => true,
            _ => return Err(fault("invalid native predicate verdict")),
        };
        queue.condition.as_mut().unwrap().verdict = Verdict::Host(run);
        platform::frame_trace::event(
            "nvn_predicate_device",
            format_args!(
                "phase=retained-read queue={} occurrence={occurrence} run={run}",
                queue.identity
            ),
        );
        Ok(Decision::Host(run))
    }
}

fn retained_gate(queue: u32, occurrence: u64) {
    platform::frame_trace::event(
        "nvn_predicate_device",
        format_args!("phase=retained-gate queue={queue} occurrence={occurrence}"),
    );
}

fn decline(queue: u32, reason: &str) {
    platform::frame_trace::event(
        "nvn_predicate_device",
        format_args!("phase=retained-verdict-fallback queue={queue} reason={reason}"),
    );
}
