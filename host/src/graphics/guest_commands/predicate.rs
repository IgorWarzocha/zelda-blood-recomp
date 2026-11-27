use super::{
    BootFault, add, fault,
    schedule::{Block, Gpu},
};
use crate::graphics::guest_memory::{
    DeviceWords, GateInputs, IssuePlan, IssuePreparation, Operand,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Condition {
    address: u64,
    not_equal: bool,
}

pub(super) enum DeviceGate {
    Ready(nvn::Program, GateInputs),
    Metadata(nvn::PredicateMetadata),
    Declined,
}

impl Condition {
    pub(super) fn try_device(
        self,
        gpu: &mut Gpu<'_>,
        words: DeviceWords,
        body: &nvn::Program,
        prefix: &[nvn::Program],
        tail: Option<u64>,
        preparation: &mut IssuePreparation,
        input_plan: Option<&IssuePlan>,
    ) -> DeviceGate {
        let mut attempt = || -> Result<DeviceGate, &'static str> {
            if !gpu.device.caps().conditional_rendering {
                return Err("capability");
            }
            let body = match body.prepare_predicate() {
                nvn::PredicatePreparation::Ready(body) => body,
                nvn::PredicatePreparation::Metadata(wait) => return Ok(DeviceGate::Metadata(wait)),
                nvn::PredicatePreparation::Declined(reason) => return Err(reason),
            };
            let operands = words
                .bind(gpu.device, self.address)
                .ok_or("operand-mapping")?;
            let (draw, mut inputs) = gpu.resources.qualify_gpu_gated_draw(
                gpu.device,
                gpu.space,
                &body,
                preparation,
                input_plan,
            )?;
            let resources = &*gpu.resources;
            let lineage = || resources.predicate_lineage(self.address, prefix, tail);
            let encoded = if resources.resident_predicate(words, preparation, &inputs) {
                gpu.device
                    .predicate_program(draw, operands, self.not_equal, self.address, lineage)
            } else {
                gpu.device
                    .predicate_programs(draw, operands, self.not_equal, self.address, lineage)
                    .map(|[comparison, body]| {
                        inputs.retain_comparison(comparison);
                        body
                    })
            };
            encoded
                .map(|body| DeviceGate::Ready(body, inputs))
                .map_err(|error| {
                    platform::frame_trace::event(
                        "nvn_predicate_device",
                        format_args!("detail={error:?} test={self:?}"),
                    );
                    "encoding"
                })
        };
        match attempt() {
            Ok(state) => state,
            Err(error) => {
                platform::frame_trace::event(
                    "nvn_predicate_device",
                    format_args!("fallback={error:?} test={self:?}"),
                );
                if error == "draw-transfer"
                    && platform::frame_trace::event_enabled("nvn_predicate_transfer_body")
                {
                    use std::sync::{
                        LazyLock,
                        atomic::{AtomicUsize, Ordering},
                    };
                    static ENABLED: LazyLock<bool> = LazyLock::new(|| {
                        std::env::var("ZELDA_PREDICATE_TRANSFER_TRACE").as_deref() == Ok("1")
                    });
                    static CAPTURED: AtomicUsize = AtomicUsize::new(0);
                    const LIMIT: usize = 256;
                    if *ENABLED
                        && CAPTURED
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                                (n < LIMIT).then_some(n + 1)
                            })
                            .is_ok()
                        && let Some(operands) = words.bind(gpu.device, self.address)
                    {
                        let lineage = gpu.resources.predicate_lineage(self.address, prefix, tail);
                        let detail = body.predicate_decline_diagnostic(&operands, prefix);
                        platform::frame_trace::event(
                            "nvn_predicate_transfer_body",
                            format_args!("test={self:?} lineage={lineage:x?} {detail}"),
                        );
                    }
                }
                DeviceGate::Declined
            }
        }
    }

    pub(super) fn address(self) -> u64 {
        self.address
    }

    pub(super) fn compare(&self, first: u64, second: u64) -> bool {
        let enabled = (first != second) == self.not_equal;
        platform::frame_trace::event("nvn_render_gate", format_args!("enabled={enabled}"));
        enabled
    }
    pub(super) fn refers_to(&self, pool: &crate::graphics::guest_memory::PoolUse<'_>) -> bool {
        pool.logical(self.address, 8) || pool.logical(self.address.saturating_add(16), 8)
    }

    pub fn new(compare: u32, address: u64) -> Result<Self, BootFault> {
        if compare > 1 || address % 8 != 0 {
            return Err(fault(("invalid render predicate", compare, address)));
        }
        Ok(Self {
            address,
            not_equal: compare == 1,
        })
    }
}

#[derive(Default)]
pub(super) struct Cursor {
    // The enclosing prefix retains this original point occurrence.
    metadata: Option<nvn::PredicateMetadata>,
    owner: Option<(usize, Condition)>,
    first: Option<u64>,
    read: Option<nvn::Readback>,
    last_block: Option<u64>,
    fresh_observations: u64,
    retained_observation_hits: u64,
}

impl Cursor {
    pub fn wait_for_metadata(&mut self, wait: nvn::PredicateMetadata) {
        debug_assert!(self.metadata.is_none() && self.owner.is_none());
        self.metadata = Some(wait);
    }

    /// Resume only when the original producer published a result. Until
    /// then, a sweep driven by unrelated work must not re-read either word.
    pub fn metadata_dependency(
        &mut self,
        queue: u32,
        point: usize,
        fragment: usize,
        test: Condition,
    ) -> Option<u64> {
        let wait = self.metadata.as_ref()?;
        let program = wait.identity();
        if !wait.result_available() {
            return Some(program);
        }
        self.metadata = None;
        platform::frame_trace::event(
            "nvn_predicate_device",
            format_args!(
                "phase=metadata-retry queue={queue} point={point} fragment={fragment} program={program} test={test:?}"
            ),
        );
        None
    }

    /// Once CPU observation starts, both operands and any pending readback
    /// belong to that original point until its decision completes.
    pub fn pending(&self) -> bool {
        self.owner.is_some()
    }

    pub fn trace_cpu(
        &mut self,
        queue: u32,
        test: Condition,
        decision: &Result<bool, Block>,
        bodies: &[nvn::Program],
        points: usize,
    ) {
        if !platform::frame_trace::event_enabled("nvn_predicate_consumer") {
            self.fresh_observations = 0;
            self.retained_observation_hits = 0;
            return;
        }
        let programs = bodies.len();
        match decision {
            Ok(run) => {
                let fresh_observations = std::mem::take(&mut self.fresh_observations);
                let retained_observation_hits = std::mem::take(&mut self.retained_observation_hits);
                platform::frame_trace::event(
                    "nvn_predicate_consumer",
                    format_args!(
                        "queue={queue} test={test:?} run={run} programs={programs} trailing_points={points} fresh_observations={fresh_observations} retained_observation_hits={retained_observation_hits}"
                    ),
                );
            }
            Err(block) => {
                let Some((value, origin)) = block.wait_trace() else {
                    return;
                };
                if self.last_block.replace(value) == Some(value) {
                    return;
                }
                platform::frame_trace::event(
                    "nvn_predicate_consumer",
                    format_args!(
                        "queue={queue} test={test:?} wait={} origin={origin} programs={programs} trailing_points={points} native_ops={} buffer_writers={} texture_writers={} late_selection={}",
                        value,
                        bodies
                            .iter()
                            .map(nvn::Program::native_commands)
                            .sum::<usize>(),
                        bodies
                            .iter()
                            .filter(|p| p.needs_linking())
                            .flat_map(nvn::Program::buffer_accesses)
                            .filter(|r| r.write)
                            .count(),
                        bodies
                            .iter()
                            .filter(|p| p.needs_linking())
                            .flat_map(nvn::Program::texture_writes)
                            .count(),
                        bodies
                            .iter()
                            .filter(|p| p.needs_linking())
                            .any(nvn::Program::has_ordered_launches)
                    ),
                );
            }
        }
    }

    pub fn observe(
        &mut self,
        point: usize,
        test: Condition,
        gpu: &mut Gpu<'_>,
    ) -> Result<Result<bool, Block>, BootFault> {
        let owner = (point, test);
        if *self.owner.get_or_insert(owner) != owner {
            return Err(fault("CPU predicate continuation changed original point"));
        }
        loop {
            let value = if let Some(read) = self.read.take() {
                if !read.receipt().completed().map_err(fault)? {
                    let receipt = read.receipt().clone();
                    self.read = Some(read);
                    return Ok(Err(Block::Physical(receipt, "predicate-readback")));
                }
                let bytes = read.finish().map_err(fault)?;
                u64::from_le_bytes(bytes.try_into().map_err(|_| fault("predicate word size"))?)
            } else {
                let address = if self.first.is_some() {
                    add(test.address, 16)?
                } else {
                    test.address
                };
                match gpu
                    .resources
                    .predicate_operand(gpu.space, gpu.device, address)?
                {
                    Operand::Ready(word) => word,
                    Operand::Sampled { value, retained } => {
                        self.fresh_observations += u64::from(!retained);
                        self.retained_observation_hits += u64::from(retained);
                        value
                    }
                    Operand::Publish(at) => return Ok(Err(Block::Publish(at))),
                    Operand::Wait(receipt) => {
                        return Ok(Err(Block::Observation(receipt, "predicate-producer")));
                    }
                    Operand::Device(read) => {
                        self.read = Some(read);
                        continue;
                    }
                }
            };
            if let Some(first) = self.first.take() {
                self.owner = None;
                self.last_block = None;
                return Ok(Ok(test.compare(first, value)));
            }
            self.first = Some(value);
        }
    }
}
