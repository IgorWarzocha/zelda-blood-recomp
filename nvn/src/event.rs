//! Command-buffer event words are real queue operations. CPU publication still
//! waits for the exact writer and its shader-fault verdict through its receipt.
use crate::{
    Device, Error, PhysicalSlice, Program, allocation::Span, commands::Op, context::Context,
};
use ash::vk;
use std::sync::Arc;

pub(crate) struct Engine {
    ctx: Arc<Context>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
}

pub(crate) struct Signal {
    engine: Arc<Engine>,
    pub destination: Span,
    pub add: bool,
    pub value: u32,
}

impl Device {
    /// Keep the original event storage and operation through physical completion.
    /// The supported release contract orders the preceding queue prefix before
    /// the word, as the former host-tail release did, without a CPU round trip.
    pub fn event_signal(
        &mut self,
        destination: &PhysicalSlice,
        add: bool,
        value: u32,
    ) -> Result<Program, Error> {
        if destination.size() != 4 || !destination.address().is_multiple_of(4) {
            return Err(Error::Invalid("unaligned event signal"));
        }
        if !Arc::ptr_eq(&destination.span.buffer.ctx, self.context()) {
            return Err(Error::WrongDevice);
        }
        // Native buffer hazards alone do not describe CPU-visible guest writes.
        // Keep the original mapping in the source footprint so host authority
        // arms the exact destination before this operation can execute.
        if destination.mapping_witnesses().next().is_none() {
            return Err(Error::Invalid(
                "event signal requires an original guest mapping",
            ));
        }
        let engine = match &self.events {
            Some(engine) => engine.clone(),
            None => {
                let engine = Arc::new(Engine::new(self.context())?);
                self.events = Some(engine.clone());
                engine
            }
        };
        let signal = Arc::new(Signal {
            engine,
            destination: destination.span.clone(),
            add,
            value,
        });
        let mut recording = self.begin_recording();
        self.record(&mut recording, |r| {
            r.attach(destination, add, true, !add)?;
            r.ops.push(Op::EventSignal(signal));
            Ok(())
        })?;
        self.finish_linkable(recording)
    }
}

impl Engine {
    fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(16)];
        let layout = unsafe {
            ctx.vk.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges),
                None,
            )
        }?;
        let mut engine = Self {
            ctx: ctx.clone(),
            layout,
            pipeline: vk::Pipeline::null(),
        };
        let spirv = include_bytes!("event/signal.comp.spv")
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
                .create_compute_pipeline(layout, &shader, "nvn.event")
        }?;
        Ok(engine)
    }
}

impl Signal {
    pub fn record(&self, cmd: vk::CommandBuffer) {
        // A command signal publishes its preceding queue prefix. This release is
        // device ordering, not host visibility or permission to read the mapping.
        let release = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(
                vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
            )];
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(
            &(self.destination.buffer.address + self.destination.offset).to_ne_bytes(),
        );
        bytes[8..12].copy_from_slice(&self.value.to_ne_bytes());
        bytes[12..].copy_from_slice(&u32::from(self.add).to_ne_bytes());
        let vk = &self.engine.ctx.vk;
        unsafe {
            vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().memory_barriers(&release),
            );
            vk.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, self.engine.pipeline);
            vk.cmd_push_constants(
                cmd,
                self.engine.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &bytes,
            );
            vk.cmd_dispatch(cmd, 1, 1, 1);
            // A mapped ADD whose result cannot be derived from qualified
            // inputs can be observed at this atomic's own completion point.
            // SET never needs that readback. Do not release unrelated bytes.
            if self.add && self.destination.buffer.raw_host.is_some() {
                let host = [vk::BufferMemoryBarrier2::default()
                    .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::HOST)
                    .dst_access_mask(vk::AccessFlags2::HOST_READ)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .buffer(self.destination.buffer.handle)
                    .offset(self.destination.offset)
                    .size(4)];
                vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().buffer_memory_barriers(&host),
                );
            }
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
