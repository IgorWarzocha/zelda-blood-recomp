//! Immutable GPU camera captures and derived temporal uniforms, eight safe slots.
use crate::{Error, gpu::buffer::Buffer};
use ash::vk;

pub(super) const MOTION_CAMERA_BYTES: u64 = 256;

pub(super) struct Camera {
    device: ash::Device,
    buffers: Vec<Buffer>,
    descriptors: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pub constants: u64,
    pub temporal: u64,
    pub status: u64,
}

impl Camera {
    pub fn new(
        device: ash::Device,
        allocator: &crate::gpu::memory::DeviceAllocator,
        alignment: u64,
        capture: Option<super::super::graphics::DeviceComputeCapture<'_>>,
    ) -> Result<Self, Error> {
        let constants = 336u64.div_ceil(alignment) * alignment;
        let temporal = constants + MOTION_CAMERA_BYTES.div_ceil(alignment) * alignment;
        let mut result = Self {
            device,
            buffers: Vec::new(),
            descriptors: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            pipeline: vk::Pipeline::null(),
            constants,
            temporal,
            status: temporal + 24,
        };
        for _ in 0..8 {
            result.buffers.push(Buffer::device_local(
                allocator,
                &result.device,
                result.status + 4,
                vk::BufferUsageFlags::TRANSFER_SRC
                    | vk::BufferUsageFlags::TRANSFER_DST
                    | vk::BufferUsageFlags::STORAGE_BUFFER
                    | vk::BufferUsageFlags::UNIFORM_BUFFER,
            )?);
        }
        let bindings: Vec<_> = (0..4)
            .map(|binding| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        result.descriptors = unsafe {
            result.device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default()
                    .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
                    .bindings(&bindings),
                None,
            )
        }
        .map_err(|_| Error::Pipeline)?;
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(32)];
        result.layout = unsafe {
            result.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[result.descriptors])
                    .push_constant_ranges(&ranges),
                None,
            )
        }
        .map_err(|_| Error::Pipeline)?;
        let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/scene-camera.comp.spv"));
        let words: Vec<u32> = bytes
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect();
        let module = unsafe {
            result
                .device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }
        .map_err(|_| Error::Shader)?;
        let pipeline = unsafe {
            result.device.create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .flags(capture.map_or(vk::PipelineCreateFlags::empty(), |c| c.flags()))
                    .layout(result.layout)
                    .stage(
                        vk::PipelineShaderStageCreateInfo::default()
                            .stage(vk::ShaderStageFlags::COMPUTE)
                            .module(module)
                            .name(c"main"),
                    )],
                None,
            )
        };
        unsafe { result.device.destroy_shader_module(module, None) };
        result.pipeline = match pipeline {
            Ok(pipelines) => pipelines[0],
            Err((pipelines, _)) => {
                for pipeline in pipelines {
                    unsafe { result.device.destroy_pipeline(pipeline, None) };
                }
                return Err(Error::Pipeline);
            }
        };
        if let Some(capture) = capture {
            capture.complete(
                result.pipeline,
                &super::super::graphics::DeviceShaderStage {
                    stage: vk::ShaderStageFlags::COMPUTE,
                    spirv: &words,
                    specialization: &[],
                    subgroup32: false,
                    full_subgroups: false,
                },
            );
        }
        Ok(result)
    }

    pub fn buffer(&self, slot: usize) -> vk::Buffer {
        self.buffers[slot].buffer
    }

    /// Caller has retired this slot's N-8 consumer and orders the original UBO's
    /// publication before the immutable copy. Previous capture stays GPU-resident.
    pub fn record(
        &self,
        command: vk::CommandBuffer,
        slot: usize,
        previous: Option<usize>,
        source: vk::Buffer,
        source_offset: u64,
        width: u32,
        height: u32,
        reset: bool,
        push: &ash::khr::push_descriptor::Device,
        fault_bank: Option<vk::Buffer>,
    ) {
        let current = self.buffer(slot);
        unsafe {
            self.device.cmd_copy_buffer(
                command,
                source,
                current,
                &[vk::BufferCopy::default()
                    .src_offset(source_offset)
                    .size(336)],
            );
        }
        super::barrier(
            &self.device,
            command,
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_WRITE,
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
        );
        let infos = [
            [vk::DescriptorBufferInfo::default()
                .buffer(current)
                .range(336)],
            [vk::DescriptorBufferInfo::default()
                .buffer(self.buffer(previous.unwrap_or(slot)))
                .range(336)],
            [vk::DescriptorBufferInfo::default()
                .buffer(current)
                .range(self.status + 4)],
            [vk::DescriptorBufferInfo::default()
                .buffer(fault_bank.unwrap_or(current))
                .range(32)],
        ];
        let writes: Vec<_> = infos
            .iter()
            .enumerate()
            .map(|(binding, info)| {
                vk::WriteDescriptorSet::default()
                    .dst_binding(binding as u32)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(info)
            })
            .collect();
        let constants = [
            width,
            height,
            (self.constants / 4) as u32,
            (self.temporal / 4) as u32,
            (self.status / 4) as u32,
            u32::from(reset),
            u32::from(previous.is_some()),
            u32::from(fault_bank.is_some()),
        ];
        let bytes: Vec<u8> = constants.into_iter().flat_map(u32::to_ne_bytes).collect();
        unsafe {
            self.device
                .cmd_bind_pipeline(command, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            push.cmd_push_descriptor_set(
                command,
                vk::PipelineBindPoint::COMPUTE,
                self.layout,
                0,
                &writes,
            );
            self.device.cmd_push_constants(
                command,
                self.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &bytes,
            );
            self.device.cmd_dispatch(command, 1, 1, 1);
        }
        super::barrier(
            &self.device,
            command,
            vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::SHADER_STORAGE_WRITE,
            vk::PipelineStageFlags2::COMPUTE_SHADER | vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::SHADER_STORAGE_READ
                | vk::AccessFlags2::UNIFORM_READ
                | vk::AccessFlags2::TRANSFER_READ,
        );
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device
                .destroy_descriptor_set_layout(self.descriptors, None);
        }
        for buffer in self.buffers.drain(..) {
            buffer.destroy(&self.device);
        }
    }
}
