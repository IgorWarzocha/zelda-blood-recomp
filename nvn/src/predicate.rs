//! An ordered comparison and a primary-command-buffer draw gate. This private
//! word is reused on the one native queue, never sampled or written by the CPU.
use crate::{
    Device, Error, PhysicalSlice, Program,
    allocation::Buffer,
    commands::Op,
    context::Context,
    hazards::access::{Scope, barrier},
};
use ash::vk::{self, AccessFlags2 as A, PipelineStageFlags2 as P};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
pub(crate) mod diagnostic;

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
    result: Arc<Buffer>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    api: ash::ext::conditional_rendering::Device,
    tracing: bool,
    trace_count: AtomicUsize,
}

pub(crate) struct Comparison {
    engine: Arc<Engine>,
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
            engine: engine.clone(),
            operands,
            not_equal,
            diagnostic,
        });
        let mut recording = self.begin_recording();
        self.record(&mut recording, |r| {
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
        Ok([
            self.finish_linkable(recording)?,
            draw.0.with_gpu_gate(engine),
        ])
    }
}

impl Engine {
    fn new(ctx: &Arc<Context>, tracing: bool) -> Result<Self, Error> {
        let result = Buffer::predicate(ctx)?;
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
            result,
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
        engine.pipeline =
            unsafe { native_vk::graphics::create_device_compute(&ctx.vk, layout, &shader) }?;
        Ok(engine)
    }

    pub fn draw(&self, cmd: vk::CommandBuffer, draw: impl FnOnce()) {
        unsafe {
            (self.api.fp().cmd_begin_conditional_rendering_ext)(
                cmd,
                &vk::ConditionalRenderingBeginInfoEXT::default().buffer(self.result.handle),
            );
        }
        draw();
        unsafe { (self.api.fp().cmd_end_conditional_rendering_ext)(cmd) };
    }
}

impl Comparison {
    pub(crate) fn read_scope(&self) -> Scope {
        let mut scope = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_READ, false);
        if self.diagnostic.is_some() {
            scope.stages |= P::COPY;
            scope.access |= A::TRANSFER_READ;
        }
        scope
    }

    pub fn record(&self, cmd: vk::CommandBuffer) {
        let engine = &self.engine;
        let vk = &engine.result.ctx.vk;
        let compute = Scope::new(P::COMPUTE_SHADER, A::SHADER_STORAGE_WRITE, true);
        let conditional = Scope::new(
            P::CONDITIONAL_RENDERING_EXT,
            A::CONDITIONAL_RENDERING_READ_EXT,
            false,
        );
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
        bytes[16..24].copy_from_slice(&engine.result.address.to_ne_bytes());
        bytes[24..].copy_from_slice(&mask.to_ne_bytes());
        let mut reuse = Scope::new(
            conditional.stages | compute.stages,
            conditional.access | compute.access,
            true,
        );
        if engine.tracing {
            reuse.stages |= P::COPY;
            reuse.access |= A::TRANSFER_READ;
        }
        let before = [barrier(engine.result.handle, 0, 4, reuse, compute)];
        let mut consumers = conditional;
        if self.diagnostic.is_some() {
            consumers.stages |= P::COPY;
            consumers.access |= A::TRANSFER_READ;
        }
        let after = [barrier(engine.result.handle, 0, 4, compute, consumers)];
        if let Some(snapshot) = &self.diagnostic {
            snapshot.inputs(cmd, &self.operands);
        }
        unsafe {
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&before),
            );
            vk.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, engine.pipeline);
            vk.cmd_push_constants(cmd, engine.layout, vk::ShaderStageFlags::COMPUTE, 0, &bytes);
            vk.cmd_dispatch(cmd, 1, 1, 1);
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&after),
            );
        }
        if let Some(snapshot) = &self.diagnostic {
            snapshot.result(cmd, &engine.result);
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let vk = &self.result.ctx.vk;
        unsafe {
            vk.destroy_pipeline(self.pipeline, None);
            vk.destroy_pipeline_layout(self.layout, None);
        }
    }
}
