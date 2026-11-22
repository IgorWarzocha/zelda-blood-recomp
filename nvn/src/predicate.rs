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
use std::sync::Arc;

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
}

pub(crate) struct Comparison {
    engine: Arc<Engine>,
    pub operands: [PredicateOperand; 2],
    not_equal: bool,
}

impl Device {
    pub fn predicate_programs(
        &mut self,
        draw: PredicateDraw,
        operands: [PredicateOperand; 2],
        not_equal: bool,
    ) -> Result<[Program; 2], Error> {
        if !self.caps().conditional_rendering {
            return Err(Error::Invalid("native render predicate unsupported"));
        }
        let engine = match &self.predicates {
            Some(engine) => engine.clone(),
            None => {
                let engine = Arc::new(Engine::new(self.context())?);
                self.predicates = Some(engine.clone());
                engine
            }
        };
        let comparison = Arc::new(Comparison {
            engine: engine.clone(),
            operands,
            not_equal,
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
    fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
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
        let reuse = Scope::new(
            conditional.stages | compute.stages,
            conditional.access | compute.access,
            true,
        );
        let before = [barrier(engine.result.handle, 0, 4, reuse, compute)];
        let after = [barrier(engine.result.handle, 0, 4, compute, conditional)];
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
