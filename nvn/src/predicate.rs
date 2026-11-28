//! An ordered comparison and a result lease owned by its original draw condition.
use crate::{
    Device, Error, PhysicalSlice, Program,
    allocation::Span,
    commands::Op,
    context::Context,
    hazards::{Scope, Use, access::barrier},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
mod binding;
pub(crate) mod diagnostic;
pub(crate) mod transfer;
mod values;
pub(crate) use binding::{Binding, Gates, OpGate};

pub enum OpPredicate {
    Run,
    Skip,
    Device {
        operands: [PredicateOperand; 2],
        not_equal: bool,
        guest_address: u64,
        inline: bool,
    },
}

#[derive(Debug, Default)]
pub struct PredicateLineage {
    pub tail: Option<u64>,
    pub cpu: [u64; 2],
    pub pools: [u64; 2],
    pub pending: [Option<(usize, u64)>; 2],
}

pub enum PredicateOperand {
    Immediate(u64),
    Device(PhysicalSlice),
}
pub struct PredicateDraw {
    pub(crate) original: Program,
    pub(crate) launches: Vec<Op>,
}

/// Only ordered Device admission leases new result words. Recorders and
/// retired programs keep individual result buffers and the executable only.
#[derive(Default)]
pub(crate) struct Admission {
    values: values::Arena,
    engine: Option<Arc<Engine>>,
}

pub(crate) struct Engine {
    ctx: Arc<Context>,
    batches: crate::upload_arena::Uploads,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    api: ash::ext::conditional_rendering::Device,
    tracing: bool,
    trace_count: AtomicUsize,
}

pub(crate) struct Gate {
    engine: Arc<Engine>,
    read: Use,
}

impl Gate {
    pub(crate) fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    pub(crate) fn read(&self) -> &Use {
        &self.read
    }
    pub(crate) fn read_for(&self, op: &Op) -> Option<&Use> {
        match op {
            Op::Clear(_) | Op::ColorMask(_) | Op::StencilMask(_) | Op::Launch(_) => {
                Some(&self.read)
            }
            op if transfer::is_action(op) => Some(&self.read),
            _ => None,
        }
    }
    pub fn execute(&self, cmd: vk::CommandBuffer, action: impl FnOnce()) {
        let result = &self.read.span;
        unsafe {
            (self.engine.api.fp().cmd_begin_conditional_rendering_ext)(
                cmd,
                &vk::ConditionalRenderingBeginInfoEXT::default()
                    .buffer(result.buffer.handle)
                    .offset(result.offset),
            );
        }
        action();
        unsafe { (self.engine.api.fp().cmd_end_conditional_rendering_ext)(cmd) };
    }
}

pub(crate) struct Comparison {
    gate: ResultOwner,
    // Original admitted native operands: mask, first, second, result address.
    // Original slices retain mapping incarnations and private upload owners.
    words: [u64; 4],
    reads: [Option<PhysicalSlice>; 2],
    pub(crate) diagnostic: Option<Arc<diagnostic::Snapshot>>,
}

enum ResultOwner {
    // The producer and every consumer lend this same immutable comparison.
    // A separate gate owner is needed only when they are separate programs.
    Inline(Gate),
    Split(Arc<Gate>),
}

impl Device {
    /// Inline only when the ordered caller has admitted the original reads
    /// without a representation bridge or intervening preservation copy.
    /// Otherwise keep the comparison programme at its original position.
    pub fn predicate_program(
        &mut self,
        draw: PredicateDraw,
        operands: [PredicateOperand; 2],
        not_equal: bool,
        guest_address: u64,
        inline: bool,
        lineage: impl FnOnce() -> PredicateLineage,
    ) -> Result<(Program, Option<Program>), Error> {
        let comparison =
            self.draw_comparison(&draw, operands, not_equal, guest_address, lineage, inline)?;
        if inline {
            return Ok((draw.with_gpu_gate(Binding::inline(comparison)), None));
        }
        let mut recording = self.begin_recording();
        self.record(&mut recording, |r| {
            let result = PhysicalSlice::private(comparison.result().clone(), true);
            r.attach(&result, false, true, false)?;
            for read in comparison.reads.iter().flatten() {
                r.attach(read, true, false, false)?;
            }
            r.ops.push(Op::Compare(comparison.clone()));
            Ok(())
        })?;
        let prelude = self.finish_linkable(recording)?;
        let ResultOwner::Split(gate) = &comparison.gate else {
            unreachable!("standalone compare must retain an independent gate")
        };
        let gated = draw.with_gpu_gate(Binding::Separate(gate.clone()));
        Ok((gated, Some(prelude)))
    }

    fn draw_comparison(
        &mut self,
        draw: &PredicateDraw,
        operands: [PredicateOperand; 2],
        not_equal: bool,
        guest_address: u64,
        lineage: impl FnOnce() -> PredicateLineage,
        inline: bool,
    ) -> Result<Arc<Comparison>, Error> {
        if !Arc::ptr_eq(self.context(), &draw.original.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let engine = match &self.predicates.engine {
            Some(engine) => engine.clone(),
            None => {
                let engine = Arc::new(Engine::new(
                    self.context(),
                    self.preparation.0.fault.tracing(),
                )?);
                self.predicates.engine = Some(engine.clone());
                engine
            }
        };
        let result = self.predicates.values.lease(&engine.ctx)?;
        let gate = Gate {
            engine: engine.clone(),
            read: Use {
                span: result,
                scope: Scope::new(
                    P::CONDITIONAL_RENDERING_EXT,
                    A::CONDITIONAL_RENDERING_READ_EXT,
                    false,
                ),
            },
        };
        let diagnostic = if engine.tracing {
            let sources = draw.original.diagnostic_sources();
            if !sources.is_empty() {
                let ordinal = engine.trace_count.fetch_add(1, Ordering::Relaxed);
                if ordinal < diagnostic::MAX_SNAPSHOTS {
                    Some(Arc::new(diagnostic::Snapshot::new(
                        self.context(),
                        sources,
                        draw.original.lifetime_key().0,
                        guest_address,
                        not_equal,
                        &operands,
                        lineage(),
                    )?))
                } else {
                    if ordinal == diagnostic::MAX_SNAPSHOTS {
                        eprintln!(
                            "nvn.predicate_snapshot capacity exhausted after {} selected bodies",
                            diagnostic::MAX_SNAPSHOTS
                        );
                    }
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let address = gate.read.span.buffer.address + gate.read.span.offset;
        let mut words = [u64::from(not_equal) << 2, 0, 0, address];
        let mut reads = [None, None];
        for (index, operand) in operands.into_iter().enumerate() {
            words[index + 1] = match operand {
                PredicateOperand::Immediate(value) => value,
                PredicateOperand::Device(slice) => {
                    if slice.size() != 8 || slice.address() % 8 != 0 {
                        return Err(Error::Invalid("unaligned render predicate operand"));
                    }
                    if !Arc::ptr_eq(self.context(), &slice.span.buffer.ctx) {
                        return Err(Error::WrongDevice);
                    }
                    if inline && !slice.guest_mapped() {
                        return Err(Error::Invalid("inline predicate requires mapped operands"));
                    }
                    if !slice.mappings_current() {
                        return Err(Error::StaleMapping);
                    }
                    words[0] |= 1 << index;
                    let address = slice.address();
                    reads[index] = Some(slice);
                    address
                }
            };
        }
        Ok(Arc::new(Comparison {
            gate: if inline {
                ResultOwner::Inline(gate)
            } else {
                ResultOwner::Split(Arc::new(gate))
            },
            words,
            reads,
            diagnostic,
        }))
    }
}

impl Engine {
    pub(crate) fn new_copy_engine(ctx: &Arc<Context>) -> Result<Arc<Self>, Error> {
        Ok(Arc::new(Self::new(ctx, false)?))
    }

    pub(crate) fn record_copy_table(&self, cmd: vk::CommandBuffer, entry_bda: u64, words: u32) {
        self.dispatch(cmd, [entry_bda, u64::from(words), 0], 64, words.div_ceil(32));
    }

    fn new(ctx: &Arc<Context>, tracing: bool) -> Result<Self, Error> {
        let range = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(28)];
        let layout = unsafe {
            ctx.vk.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&range),
                None,
            )
        }?;
        let mut engine = Self {
            ctx: ctx.clone(),
            batches: crate::upload_arena::Uploads::shader_data(),
            layout,
            pipeline: vk::Pipeline::null(),
            api: ash::ext::conditional_rendering::Device::new(&ctx.instance, &ctx.vk),
            tracing,
            trace_count: AtomicUsize::new(0),
        };
        let spirv = include_bytes!("predicate/compare.comp.spv")
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect::<Vec<_>>();
        let shader = native_vk::graphics::DeviceShaderStage {
            stage: vk::ShaderStageFlags::COMPUTE,
            spirv: &spirv,
            specialization: &[],
            subgroup32: false,
            full_subgroups: false,
        };
        engine.pipeline = unsafe {
            ctx.renderer
                .create_compute_pipeline(layout, &shader, "nvn.predicate")
        }?;
        Ok(engine)
    }

    pub(crate) fn batch_data(
        &self,
        rows: impl ExactSizeIterator<Item = [u64; 8]>,
    ) -> Result<Span, Error> {
        self.batches.fill(
            &self.ctx,
            rows.len() * 64,
            |error| error,
            |out| {
                let mut words = rows.flatten();
                for slot in out.chunks_exact_mut(8) {
                    let word = words
                        .next()
                        .ok_or(Error::Invalid("short predicate batch"))?;
                    slot.write_copy_of_slice(&word.to_ne_bytes());
                }
                if words.next().is_some() {
                    return Err(Error::Invalid("oversize predicate batch"));
                }
                Ok(unsafe { out.assume_init_ref() })
            },
        )
    }

    pub(crate) fn record_batch(&self, cmd: vk::CommandBuffer, table: u64, count: u32) {
        self.dispatch(cmd, [table, u64::from(count), 0], 8, count.div_ceil(32));
    }

    fn dispatch(&self, cmd: vk::CommandBuffer, words: [u64; 3], mask: u32, groups: u32) {
        self.bind(cmd, words, mask);
        unsafe { self.ctx.vk.cmd_dispatch(cmd, groups, 1, 1) };
    }

    fn bind(&self, cmd: vk::CommandBuffer, words: [u64; 3], mask: u32) {
        let mut bytes = [0; 28];
        for (slot, word) in bytes[..24].chunks_exact_mut(8).zip(words) {
            slot.copy_from_slice(&word.to_ne_bytes());
        }
        bytes[24..].copy_from_slice(&mask.to_ne_bytes());
        unsafe {
            self.ctx
                .vk
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            self.ctx.vk.cmd_push_constants(
                cmd,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &bytes,
            );
        }
    }
}

impl Comparison {
    pub(crate) fn gate_identity(&self) -> usize {
        self.gate() as *const Gate as usize
    }

    pub(crate) fn engine(&self) -> &Arc<Engine> {
        &self.gate().engine
    }

    pub(crate) fn batchable(&self) -> bool {
        self.diagnostic.is_none()
    }

    pub(crate) fn operands(&self) -> &[u64; 4] {
        &self.words
    }

    pub(crate) fn table_words(&self, mirror: u64) -> [u64; 8] {
        let [mask, first, second, dst] = self.words;
        [4, mask, first, second, dst, mirror, 0, 0]
    }

    pub(crate) fn reads(&self) -> impl Iterator<Item = &Span> {
        self.reads.iter().flatten().map(|slice| &slice.span)
    }

    pub(crate) fn result(&self) -> &Span {
        &self.gate().read.span
    }

    pub(crate) fn gate(&self) -> &Gate {
        match &self.gate {
            ResultOwner::Inline(gate) => gate,
            ResultOwner::Split(gate) => gate,
        }
    }
    pub(crate) fn result_scope(&self) -> Scope {
        let mut scope = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true);
        if self.diagnostic.is_some() {
            scope.stages |= P::COPY;
            scope.access |= A::TRANSFER_READ;
        }
        scope
    }
    pub(crate) fn read_scope(&self) -> Scope {
        let mut scope = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false);
        if self.diagnostic.is_some() {
            scope.stages |= P::COPY;
            scope.access |= A::TRANSFER_READ;
        }
        scope
    }
    pub fn record(&self, cmd: vk::CommandBuffer) {
        let engine = self.engine();
        let vk = &engine.ctx.vk;
        let result = self.result();
        let [mask, first, second, dst] = self.words;
        if let Some(snapshot) = &self.diagnostic {
            snapshot.inputs(cmd, self);
        }
        // Normal range hazards own result production, conditional consumption
        // and genuine replay. Distinct words introduce no scratch reuse edge.
        engine.dispatch(cmd, [first, second, dst], mask as u32, 1);
        if let Some(snapshot) = &self.diagnostic {
            let dependency = [barrier(
                result.buffer.handle,
                result.offset,
                result.offset + 4,
                Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true),
                Scope::new(P::COPY, A::TRANSFER_READ, false),
            )];
            unsafe {
                vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&dependency),
                );
            }
            snapshot.result(cmd, result);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_pipeline(self.pipeline, None);
            self.ctx.vk.destroy_pipeline_layout(self.layout, None);
        }
    }
}
