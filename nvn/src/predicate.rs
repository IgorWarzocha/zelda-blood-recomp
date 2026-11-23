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
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
pub(crate) mod diagnostic;
mod values;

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
pub struct PredicateDraw(pub(crate) Program);

pub(crate) struct Engine {
    ctx: Arc<Context>,
    values: Mutex<values::Arena>,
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
    pub(crate) fn read(&self) -> &Use {
        &self.read
    }
    pub(crate) fn read_for(&self, op: &Op) -> Option<&Use> {
        match op {
            Op::Clear(_) => Some(&self.read),
            Op::Launch(launch) if launch.draw().is_some() => Some(&self.read),
            _ => None,
        }
    }
    pub fn draw(&self, cmd: vk::CommandBuffer, draw: impl FnOnce()) {
        let result = &self.read.span;
        unsafe {
            (self.engine.api.fp().cmd_begin_conditional_rendering_ext)(
                cmd,
                &vk::ConditionalRenderingBeginInfoEXT::default()
                    .buffer(result.buffer.handle)
                    .offset(result.offset),
            );
        }
        draw();
        unsafe { (self.engine.api.fp().cmd_end_conditional_rendering_ext)(cmd) };
    }
}

pub(crate) struct Comparison {
    gate: Arc<Gate>,
    pub operands: [PredicateOperand; 2],
    not_equal: bool,
    pub(crate) diagnostic: Option<Arc<diagnostic::Snapshot>>,
}

impl Device {
    pub fn predicate_programs(
        &mut self,
        draw: PredicateDraw,
        operands: [PredicateOperand; 2],
        not_equal: bool,
        guest_address: u64,
        lineage: impl FnOnce() -> PredicateLineage,
    ) -> Result<[Program; 2], Error> {
        if !self.caps().conditional_rendering {
            return Err(Error::Invalid("native render predicate unsupported"));
        }
        let engine = match &self.predicates {
            Some(engine) => engine.clone(),
            None => {
                let engine = Arc::new(Engine::new(
                    self.context(),
                    self.preparation.0.fault.tracing(),
                )?);
                self.predicates = Some(engine.clone());
                engine
            }
        };
        let result = engine
            .values
            .lock()
            .map_err(|_| Error::Invalid("predicate value pages poisoned"))?
            .lease(self.context())?;
        let gate = Arc::new(Gate {
            engine: engine.clone(),
            read: Use {
                span: result,
                scope: Scope::new(
                    P::CONDITIONAL_RENDERING_EXT,
                    A::CONDITIONAL_RENDERING_READ_EXT,
                    false,
                ),
            },
        });
        let diagnostic = if engine.tracing {
            let sources = draw.0.diagnostic_sources();
            if !sources.is_empty() {
                let ordinal = engine.trace_count.fetch_add(1, Ordering::Relaxed);
                if ordinal < diagnostic::MAX_SNAPSHOTS {
                    Some(Arc::new(diagnostic::Snapshot::new(
                        self.context(),
                        sources,
                        draw.0.lifetime_key().0,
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
        let comparison = Arc::new(Comparison {
            gate: gate.clone(),
            operands,
            not_equal,
            diagnostic,
        });
        let mut recording = self.begin_recording();
        self.record(&mut recording, |r| {
            let result = PhysicalSlice::private(gate.read.span.clone(), true);
            r.attach(&result, false, true, false)?;
            for operand in &comparison.operands {
                if let PredicateOperand::Device(slice) = operand {
                    if slice.size() != 8 || slice.address() % 8 != 0 {
                        return Err(Error::Invalid("unaligned render predicate operand"));
                    }
                    r.attach(slice, true, false, false)?;
                }
            }
            r.ops.push(Op::Compare(comparison));
            Ok(())
        })?;
        Ok([self.finish_linkable(recording)?, draw.0.with_gpu_gate(gate)])
    }
}

impl Engine {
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
            values: Default::default(),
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
}

impl Comparison {
    pub(crate) fn gate_identity(&self) -> usize {
        Arc::as_ptr(&self.gate) as usize
    }

    pub(crate) fn tape_words(&self, mirror: u64) -> Option<[u64; 8]> {
        if self.diagnostic.is_some() {
            return None;
        }
        let mut mask = u64::from(self.not_equal) << 2;
        let operands = std::array::from_fn::<_, 2, _>(|i| match &self.operands[i] {
            PredicateOperand::Immediate(value) => *value,
            PredicateOperand::Device(slice) => {
                mask |= 1 << i;
                slice.address()
            }
        });
        let dst = self.result();
        Some([
            4,
            mask,
            operands[0],
            operands[1],
            dst.buffer.address + dst.offset,
            mirror,
            0,
            0,
        ])
    }

    pub(crate) fn result(&self) -> &Span {
        &self.gate.read.span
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
        let engine = &self.gate.engine;
        let vk = &engine.ctx.vk;
        let result = self.result();
        let mut mask = u32::from(self.not_equal) << 2;
        let mut bytes = [0u8; 28];
        for (i, operand) in self.operands.iter().enumerate() {
            let word = match operand {
                PredicateOperand::Immediate(word) => *word,
                PredicateOperand::Device(slice) => {
                    mask |= 1 << i;
                    slice.address()
                }
            };
            bytes[i * 8..i * 8 + 8].copy_from_slice(&word.to_ne_bytes());
        }
        bytes[16..24].copy_from_slice(&(result.buffer.address + result.offset).to_ne_bytes());
        bytes[24..].copy_from_slice(&mask.to_ne_bytes());
        if let Some(snapshot) = &self.diagnostic {
            snapshot.inputs(cmd, &self.operands);
        }
        // Normal range hazards own result production, conditional consumption
        // and genuine replay. Distinct words introduce no scratch reuse edge.
        unsafe {
            vk.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, engine.pipeline);
            vk.cmd_push_constants(cmd, engine.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
            vk.cmd_dispatch(cmd, 1, 1, 1);
        }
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
